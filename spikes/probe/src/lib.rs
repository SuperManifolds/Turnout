//! Helpers shared by the GPUI spikes: a log that also goes to a file (a
//! Windows GUI process started as a scheduled task has no console), the
//! process memory figure each OS reports, and a std-only async channel that
//! carries events from foreign threads into a GPUI foreground task.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Poll, Waker};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Environment variable naming the directory the log file goes to.
const LOG_DIR_ENV: &str = "SPIKE_LOG_DIR";

struct LogState {
    file: Option<File>,
    start: Instant,
}

static LOG: OnceLock<Mutex<LogState>> = OnceLock::new();

/// Opens `<SPIKE_LOG_DIR or cwd>/<name>-<os>-<unix seconds>.log` and returns its path.
pub fn init_log(name: &str) -> String {
    let dir = std::env::var(LOG_DIR_ENV).unwrap_or_else(|_| ".".to_owned());
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = format!("{dir}/{name}-{}-{secs}.log", std::env::consts::OS);
    let file = File::create(&path).ok();
    let state = LogState {
        file,
        start: Instant::now(),
    };
    let _ = LOG.set(Mutex::new(state));
    path
}

/// Writes one line, prefixed with the seconds since `init_log`, to stdout and the log file.
pub fn log(line: impl AsRef<str>) {
    let Some(lock) = LOG.get() else {
        println!("{}", line.as_ref());
        return;
    };
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let text = format!(
        "[{:8.2}] {}",
        state.start.elapsed().as_secs_f64(),
        line.as_ref()
    );
    println!("{text}");
    if let Some(file) = state.file.as_mut() {
        let _ = writeln!(file, "{text}");
        let _ = file.flush();
    }
}

/// The process memory figure each OS's acceptance uses: macOS physical
/// footprint, Windows private bytes, Linux PSS. Returns the metric name and bytes.
pub fn memory() -> Option<(&'static str, u64)> {
    platform_memory()
}

/// `memory()` as a short human string, in MiB.
pub fn memory_text() -> String {
    match memory() {
        Some((name, bytes)) => format!("{name}={:.1} MiB", bytes as f64 / 1_048_576.0),
        None => "memory=unavailable".to_owned(),
    }
}

#[cfg(target_os = "macos")]
fn platform_memory() -> Option<(&'static str, u64)> {
    /// `RUSAGE_INFO_V0` from `<sys/resource.h>`.
    const RUSAGE_INFO_V0: i32 = 0;

    #[repr(C)]
    #[derive(Default)]
    struct RusageInfoV0 {
        uuid: [u8; 16],
        user_time: u64,
        system_time: u64,
        pkg_idle_wkups: u64,
        interrupt_wkups: u64,
        pageins: u64,
        wired_size: u64,
        resident_size: u64,
        phys_footprint: u64,
        proc_start_abstime: u64,
        proc_exit_abstime: u64,
    }

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageInfoV0) -> i32;
    }

    let mut info = RusageInfoV0::default();
    let pid = std::process::id() as i32;
    // SAFETY: `info` is a writable `rusage_info_v0`, the layout flavor 0 fills.
    let rc = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V0, &raw mut info) };
    (rc == 0).then_some(("phys_footprint", info.phys_footprint))
}

#[cfg(windows)]
fn platform_memory() -> Option<(&'static str, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `counters` is a writable PROCESS_MEMORY_COUNTERS_EX whose `cb` names its size.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    (ok != 0).then_some(("private_bytes", counters.PrivateUsage as u64))
}

#[cfg(target_os = "linux")]
fn platform_memory() -> Option<(&'static str, u64)> {
    let text = std::fs::read_to_string("/proc/self/smaps_rollup").ok()?;
    let kib: u64 = text
        .lines()
        .find_map(|line| line.strip_prefix("Pss:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(("pss", kib * 1024))
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn platform_memory() -> Option<(&'static str, u64)> {
    None
}

struct Shared<T> {
    queue: Mutex<(VecDeque<T>, Option<Waker>)>,
    senders: AtomicUsize,
}

/// The sending half of [`channel`]. Any thread may send.
pub struct Sender<T>(Arc<Shared<T>>);

/// The receiving half of [`channel`], awaited on one task.
pub struct Receiver<T>(Arc<Shared<T>>);

/// An unbounded channel whose receiver is a future, so a GPUI foreground task
/// can await events that tray-icon or a worker thread sends.
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared {
        queue: Mutex::new((VecDeque::new(), None)),
        senders: AtomicUsize::new(1),
    });
    (Sender(Arc::clone(&shared)), Receiver(shared))
}

impl<T> Sender<T> {
    /// Queues `value` and wakes the receiver.
    pub fn send(&self, value: T) {
        let waker = {
            let mut queue = self.0.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.0.push_back(value);
            queue.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.senders.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(&self.0))
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        if self.0.senders.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        let waker = self
            .0
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Receiver<T> {
    /// The next value, or `None` once every sender is gone and the queue is empty.
    pub async fn recv(&mut self) -> Option<T> {
        std::future::poll_fn(|cx| {
            let mut queue = self.0.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(value) = queue.0.pop_front() {
                return Poll::Ready(Some(value));
            }
            if self.0.senders.load(Ordering::SeqCst) == 0 {
                return Poll::Ready(None);
            }
            queue.1 = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}
