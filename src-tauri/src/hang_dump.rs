//! Minidump of the live process for a hung ORM render.
//!
//! When the watchdog in `orm_tiles` gives up on a render, the first hang per
//! process goes to Sentry with a minidump attached whose "crashing" thread is the
//! hung render worker, so Sentry symbolicates where that worker is blocked: inside
//! maplibre-native waiting on a resource, or in the GPU driver.
//!
//! Only Windows takes the dump. On Linux, minidump-writer reads threads with
//! ptrace, which does not work on the calling process's own threads ("Ptrace does
//! not function within the same process"), and macOS records no worker thread id.
//! On those platforms the hang report carries only its text.

use std::io;

#[cfg(windows)]
use std::io::{Read, Seek, SeekFrom};
#[cfg(windows)]
use std::path::Path;

/// Largest dump attached to a hang report, matching the `WebView2` crash dump cap.
/// A normal minidump (thread stacks, no heap) is usually a few MiB.
#[cfg(windows)]
const MAX_DUMP_BYTES: u64 = 20 * 1024 * 1024;

/// The calling thread's native id, for [`capture`]. `None` where no dump is taken.
#[cfg(windows)]
pub(crate) fn current_thread_id() -> Option<u32> {
    // SAFETY: `GetCurrentThreadId` takes no arguments and cannot fail.
    let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    // No running thread has id 0, which Windows reserves for the idle process.
    (id != 0).then_some(id)
}

/// The calling thread's native id, for [`capture`]. `None` where no dump is taken.
#[cfg(not(windows))]
pub(crate) fn current_thread_id() -> Option<u32> {
    None
}

/// A minidump of this process with `thread` as its crashing thread, for a hang
/// report, or `None` when there is no thread id or the dump fails (logged).
pub(crate) fn dump_thread(thread: Option<u32>) -> Option<Vec<u8>> {
    capture(thread?)
        .inspect_err(|err| tracing::warn!("ORM hang minidump not taken: {err}"))
        .ok()
}

/// A minidump of this process with `thread` as its crashing thread: the stacks
/// of every thread, with `thread` suspended while its registers are read. The
/// dump goes through a temporary file, which is removed afterwards.
#[cfg(windows)]
fn capture(thread: u32) -> io::Result<Vec<u8>> {
    let path = std::env::temp_dir().join(format!(
        "turnout-orm-hang-{}-{thread}.dmp",
        std::process::id()
    ));
    let dump = write_dump(&path, thread);
    if let Err(err) = std::fs::remove_file(&path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!("could not remove {}: {err}", path.display());
    }
    dump
}

#[cfg(not(windows))]
fn capture(thread: u32) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("no minidump of thread {thread} off Windows"),
    ))
}

/// Writes the dump to `path` and reads it back, refusing one over [`MAX_DUMP_BYTES`].
#[cfg(windows)]
fn write_dump(path: &Path, thread: u32) -> io::Result<Vec<u8>> {
    use minidump_writer::minidump_writer::MinidumpWriter;

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    MinidumpWriter::dump_local_context(None, Some(thread), None, &mut file)
        .map_err(io::Error::other)?;
    let size = file.metadata()?.len();
    if size > MAX_DUMP_BYTES {
        return Err(io::Error::other(format!(
            "dump is {size} bytes, over the {MAX_DUMP_BYTES} byte cap"
        )));
    }
    let mut dump = Vec::with_capacity(usize::try_from(size).unwrap_or_default());
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut dump)?;
    Ok(dump)
}

#[cfg(all(test, windows))]
mod tests {
    use super::{capture, current_thread_id};
    use std::sync::mpsc;

    /// Every minidump starts with this signature.
    const MINIDUMP_SIGNATURE: &[u8] = b"MDMP";

    #[test]
    fn a_parked_thread_is_dumped() {
        let (id_tx, id_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let parked = std::thread::spawn(move || {
            id_tx.send(current_thread_id()).expect("send thread id");
            // Blocks until the sender drops, standing in for a hung render.
            let _ = release_rx.recv();
        });
        let thread = id_rx
            .recv()
            .expect("receive thread id")
            .expect("Windows threads have ids");

        let dump = capture(thread);
        drop(release_tx);
        parked.join().expect("parked thread exits");

        let dump = dump.expect("capture a minidump");
        assert!(dump.starts_with(MINIDUMP_SIGNATURE), "{:?}", dump.get(..4));
    }
}
