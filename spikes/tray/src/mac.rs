//! macOS self-test driver. The menu is opened from a CoreFoundation run loop
//! timer, outside any GPUI task, as a real click on the status item opens it
//! from the event loop. A GPUI task then picks an item through `NSMenu` and
//! ends tracking, which only happens if GPUI tasks run during menu tracking.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::AsyncApp;
use spike_probe::log;
use tray_icon::TrayIcon;

/// How long the GPUI task waits before picking, with the menu open.
/// `SPIKE_TRAY_HOLD_MS` overrides it, to leave time for a screenshot.
const PICK_DELAY: Duration = Duration::from_millis(700);
/// When a run loop timer closes the menu if the GPUI task never ran.
const RESCUE_DELAY_SECS: f64 = 15.0;
const MENU_OPEN_LIMIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFRunLoopTimerCreate(
        allocator: *const c_void,
        fire_date: f64,
        interval: f64,
        flags: usize,
        order: isize,
        callout: extern "C" fn(*mut c_void, *mut c_void),
        context: *mut TimerContext,
    ) -> *mut c_void;
    fn CFRunLoopAddTimer(run_loop: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRelease(object: *const c_void);
}

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

/// `CFRunLoopTimerContext`; `info` carries the job id to the callout.
#[repr(C)]
struct TimerContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

thread_local! {
    static TIMER_JOBS: RefCell<HashMap<usize, Box<dyn FnOnce()>>> = RefCell::new(HashMap::new());
    static NEXT_JOB: Cell<usize> = const { Cell::new(0) };
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
}

/// Opens the icon's menu, picks item `index` from a GPUI task, and returns once tracking ended.
pub async fn pick(tray: &Rc<TrayIcon>, index: isize, ticks: &Rc<Cell<u64>>, cx: &mut AsyncApp) {
    let opener = Rc::clone(tray);
    let open_ticks = Rc::clone(ticks);
    after(0.0, move || {
        MENU_OPEN.with(|open| open.set(true));
        let start = open_ticks.get();
        log("menu opening from a run loop timer");
        opener.show_menu();
        MENU_OPEN.with(|open| open.set(false));
        log(format!(
            "menu closed; GPUI heartbeat ticked {} times while it tracked",
            open_ticks.get() - start
        ));
    });
    let rescuer = Rc::clone(tray);
    after(RESCUE_DELAY_SECS, move || {
        if MENU_OPEN.with(Cell::get) {
            log(
                "menu still tracking: no GPUI task ran during tracking; cancelling from a run loop timer",
            );
            cancel_tracking(&rescuer);
        }
    });

    if !wait_until(cx, MENU_OPEN_LIMIT, || MENU_OPEN.with(Cell::get)).await {
        log("CHECK menu opened: FAILED (performClick did not start tracking)");
        return;
    }
    let hold = std::env::var("SPIKE_TRAY_HOLD_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(PICK_DELAY, Duration::from_millis);
    cx.background_executor().timer(hold).await;
    log(format!(
        "GPUI task running while the menu tracks: closing it to pick item {index}"
    ));
    let Some(menu) = status_menu(tray) else {
        log("CHECK status item has its menu while tracking: FAILED");
        return;
    };
    // Close the menu first and pick once `show_menu` has returned, as AppKit
    // sends a clicked item's action after tracking ends. Picking while it
    // tracks delivers the command while `show_menu` still borrows the
    // TrayIcon, and any TrayIcon call from the GPUI task then panics.
    // SAFETY: `menu` is the status item's NSMenu, which tray-icon keeps alive
    // for the icon's lifetime; used on the main thread.
    unsafe { send(menu, c"cancelTracking") };
    if !wait_until(cx, MENU_OPEN_LIMIT, || !MENU_OPEN.with(Cell::get)).await {
        log("CHECK menu closed after cancelTracking: FAILED");
        return;
    }
    // SAFETY: as above.
    unsafe { send_index(menu, c"performActionForItemAtIndex:", index) };
}

async fn wait_until(cx: &AsyncApp, limit: Duration, done: impl Fn() -> bool) -> bool {
    let mut waited = Duration::ZERO;
    while waited < limit {
        if done() {
            return true;
        }
        cx.background_executor().timer(POLL).await;
        waited += POLL;
    }
    done()
}

fn cancel_tracking(tray: &TrayIcon) {
    if let Some(menu) = status_menu(tray) {
        // SAFETY: as in `pick`.
        unsafe { send(menu, c"cancelTracking") };
    }
}

/// The status item's menu, set only while `show_menu` tracks it.
fn status_menu(tray: &TrayIcon) -> Option<*const c_void> {
    let item = tray.ns_status_item()?;
    let item: *const c_void = (&raw const *item).cast();
    // SAFETY: `item` is a live NSStatusItem; `menu` takes no arguments and returns an object.
    let menu = unsafe { send(item, c"menu") };
    (!menu.is_null()).then_some(menu)
}

unsafe fn send(receiver: *const c_void, selector: &std::ffi::CStr) -> *const c_void {
    type Send0 = unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void;
    // SAFETY: objc_msgSend called through the exact signature of the selector.
    unsafe {
        let send: Send0 = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(receiver, sel_registerName(selector.as_ptr()))
    }
}

unsafe fn send_index(receiver: *const c_void, selector: &std::ffi::CStr, index: isize) {
    type SendIndex = unsafe extern "C" fn(*const c_void, *const c_void, isize);
    // SAFETY: as in `send`, for a selector taking one NSInteger.
    unsafe {
        let send: SendIndex = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(receiver, sel_registerName(selector.as_ptr()), index);
    }
}

/// Runs `job` from a main run loop timer `delay_secs` from now, in the common
/// modes, so it also fires while a menu tracks.
fn after(delay_secs: f64, job: impl FnOnce() + 'static) {
    let id = NEXT_JOB.with(|next| next.replace(next.get() + 1));
    TIMER_JOBS.with(|jobs| jobs.borrow_mut().insert(id, Box::new(job)));
    let mut context = TimerContext {
        version: 0,
        info: id as *mut c_void,
        retain: std::ptr::null(),
        release: std::ptr::null(),
        copy_description: std::ptr::null(),
    };
    // SAFETY: a one-shot timer on the main run loop. CF copies the context, and
    // the run loop keeps the timer alive after our reference is released.
    unsafe {
        let timer = CFRunLoopTimerCreate(
            std::ptr::null(),
            CFAbsoluteTimeGetCurrent() + delay_secs,
            0.0,
            0,
            0,
            fire,
            &raw mut context,
        );
        CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        CFRelease(timer);
    }
}

/// Runs the job whose id the timer carries.
extern "C" fn fire(_: *mut c_void, info: *mut c_void) {
    let job = TIMER_JOBS.with(|jobs| jobs.borrow_mut().remove(&(info as usize)));
    if let Some(job) = job {
        job();
    }
}
