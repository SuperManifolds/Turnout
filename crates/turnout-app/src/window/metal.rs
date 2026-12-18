//! Caps each window's `CAMetalLayer` at two drawables. GPUI creates the layer
//! with three, and each drawable of a 1512x982 @2x window holds 23.8 MB for
//! the window's whole life. Two were measured to draw as fast while panning.
//! A live resize presents each frame with the window's transaction, and with
//! two drawables most of each frame waited in `nextDrawable`, so the layers get
//! three while a window is being resized and two again once it settles.
//!
//! GPUI doesn't expose the layer, so this walks the app's `NSWindow`s through
//! the Objective-C runtime: GPUI's view is a subview of each window's content
//! view, and its backing layer is the `CAMetalLayer`. Setting the count again
//! on a layer that already has it changes nothing, so calling this after every
//! window opens is safe.

use std::ffi::{CStr, c_char, c_void};

/// Drawables each window's layer may hold.
pub const MAX_DRAWABLES: usize = 2;
/// Drawables while a window is being resized.
pub const RESIZE_DRAWABLES: usize = 3;
/// How deep below a content view GPUI's view is looked for.
const MAX_VIEW_DEPTH: usize = 2;

type Id = *mut c_void;
type Sel = *const c_void;

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}

/// Sets every open window's Metal layer to hold at most `count` drawables and
/// returns how many layers it set. Call on the main thread, as GPUI's
/// callbacks run.
pub fn set_drawables(count: usize) -> usize {
    // SAFETY: every message goes to an object of the class that defines it
    // (`NSApplication`, `NSArray`, `NSWindow`, `NSView`, `CAMetalLayer`, the
    // last checked with `isKindOfClass:`), with the argument and return types
    // AppKit declares, on the main thread.
    unsafe {
        let metal = class(c"CAMetalLayer");
        if metal.is_null() {
            return 0;
        }
        let app = send(class(c"NSApplication"), c"sharedApplication");
        array(send(app, c"windows"))
            .into_iter()
            .map(|window| limit_view(send(window, c"contentView"), metal, count, MAX_VIEW_DEPTH))
            .sum()
    }
}

/// Caps `view`'s layer at `count` drawables when it is a `CAMetalLayer`, and
/// those of its subviews down to `depth` levels. Returns how many layers it
/// capped.
unsafe fn limit_view(view: Id, metal: Id, count: usize, depth: usize) -> usize {
    if view.is_null() {
        return 0;
    }
    // SAFETY: `view` is a live `NSView` (see `limit_drawables`).
    unsafe {
        let layer = send(view, c"layer");
        let mut capped = 0;
        if !layer.is_null() && is_kind_of(layer, metal) {
            set_count(layer, count);
            capped += usize::from(drawable_count(layer) == count);
        }
        if depth == 0 {
            return capped;
        }
        capped
            + array(send(view, c"subviews"))
                .into_iter()
                .map(|subview| limit_view(subview, metal, count, depth - 1))
                .sum::<usize>()
    }
}

unsafe fn class(name: &CStr) -> Id {
    // SAFETY: `name` is a NUL-terminated class name.
    unsafe { objc_getClass(name.as_ptr()) }
}

unsafe fn selector(name: &CStr) -> Sel {
    // SAFETY: `name` is a NUL-terminated selector name.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// Sends a message that takes no argument and returns an object.
unsafe fn send(receiver: Id, name: &CStr) -> Id {
    // SAFETY: `objc_msgSend` called with the prototype the method has.
    unsafe {
        let send: unsafe extern "C" fn(Id, Sel) -> Id =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(receiver, selector(name))
    }
}

/// The objects in an `NSArray`, empty for `nil`.
unsafe fn array(array: Id) -> Vec<Id> {
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: `count` returns `NSUInteger` and `objectAtIndex:` takes one.
    unsafe {
        let count: unsafe extern "C" fn(Id, Sel) -> usize =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let at: unsafe extern "C" fn(Id, Sel, usize) -> Id =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        let len = count(array, selector(c"count"));
        (0..len)
            .map(|index| at(array, selector(c"objectAtIndex:"), index))
            .collect()
    }
}

unsafe fn is_kind_of(object: Id, class: Id) -> bool {
    // SAFETY: `isKindOfClass:` takes a class and returns a one-byte `BOOL`.
    unsafe {
        let is_kind: unsafe extern "C" fn(Id, Sel, Id) -> u8 =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        is_kind(object, selector(c"isKindOfClass:"), class) != 0
    }
}

unsafe fn drawable_count(layer: Id) -> usize {
    // SAFETY: `maximumDrawableCount` returns an `NSUInteger`.
    unsafe {
        let get: unsafe extern "C" fn(Id, Sel) -> usize =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        get(layer, selector(c"maximumDrawableCount"))
    }
}

unsafe fn set_count(layer: Id, count: usize) {
    // SAFETY: `setMaximumDrawableCount:` takes an `NSUInteger`.
    unsafe {
        let set: unsafe extern "C" fn(Id, Sel, usize) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        set(layer, selector(c"setMaximumDrawableCount:"), count);
    }
}
