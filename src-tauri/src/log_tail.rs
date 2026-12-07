//! The last few hundred log lines, for Sentry reports.
//!
//! A `tracing` layer keeps recent lines in memory. Rust errors, panics and user
//! feedback carry them as a `log-tail.txt` attachment. A native crash kills the
//! process before it can send anything, so a writer thread mirrors the lines to a
//! file that the crash reporter process attaches to the minidump event.
//!
//! Lines pass through [`scrub`] first: tile x/y and URL secrets never leave the
//! machine. Zoom levels and view names stay, since they say where a bug is
//! without saying where the user is.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, Layer};

use crate::server_core::UnpoisonExt;

/// Lines kept in memory and in the file.
const CAPACITY: usize = 300;
/// A single line longer than this is cut, so one huge log line can't fill the tail.
const MAX_LINE_BYTES: usize = 2048;
/// How often the writer thread copies new lines to the file.
const WRITE_INTERVAL: Duration = Duration::from_secs(5);
/// Attachment name in Sentry.
pub(crate) const ATTACHMENT_NAME: &str = "log-tail.txt";
/// Query keys whose values are credentials (the Apple Maps access key, API keys).
const SECRET_QUERY_KEYS: &[&str] = &[
    "accesskey",
    "access_token",
    "api_key",
    "apikey",
    "key",
    "token",
];
/// Placeholder for a scrubbed value.
const REDACTED: &str = "?";

static LINES: LazyLock<Mutex<VecDeque<String>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(CAPACITY)));
/// Set when a line arrives, cleared when the writer copies the tail to disk.
static DIRTY: AtomicBool = AtomicBool::new(false);

/// The tail file, next to the tile cache. The crash reporter reads the same path.
pub(crate) fn file_path() -> PathBuf {
    dirs_next::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("turnout")
        .join(ATTACHMENT_NAME)
}

/// The tail as one text blob, oldest line first.
pub(crate) fn contents() -> String {
    let lines = LINES.lock().unpoison();
    let mut out = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for line in lines.iter() {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The tail, for the problem report form to attach.
#[tauri::command]
pub fn recent_log() -> String {
    contents()
}

/// The tail as a Sentry attachment.
pub(crate) fn attachment() -> sentry::protocol::Attachment {
    sentry::protocol::Attachment {
        buffer: contents().into_bytes(),
        filename: ATTACHMENT_NAME.to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    }
}

/// The tail the crash reporter process finds on disk, written by the app process.
pub(crate) fn file_attachment() -> Option<sentry::protocol::Attachment> {
    let buffer = std::fs::read(file_path()).ok()?;
    Some(sentry::protocol::Attachment {
        buffer,
        filename: ATTACHMENT_NAME.to_owned(),
        content_type: Some("text/plain".to_owned()),
        ..Default::default()
    })
}

/// Starts the thread that mirrors the tail to [`file_path`]. Clears what a
/// previous run left, so a crash report never carries another run's lines.
pub(crate) fn spawn_writer() {
    let path = file_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, b"");
    let spawned = std::thread::Builder::new()
        .name("log-tail".into())
        .spawn(move || {
            loop {
                std::thread::sleep(WRITE_INTERVAL);
                if DIRTY.swap(false, Ordering::Relaxed) {
                    let _ = std::fs::write(&path, contents());
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("log tail writer not started: {e}");
    }
}

fn push(line: String) {
    let mut lines = LINES.lock().unpoison();
    if lines.len() == CAPACITY {
        lines.pop_front();
    }
    lines.push_back(line);
    drop(lines);
    DIRTY.store(true, Ordering::Relaxed);
}

/// Formats an event's message and fields, `message key=value ...`.
#[derive(Default)]
struct LineVisitor {
    message: String,
    fields: String,
    /// The real target of a `log`-crate record bridged through `tracing-log`.
    log_target: Option<String>,
}

impl Visit for LineVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message.push_str(value),
            "log.target" => self.log_target = Some(value.to_owned()),
            name if name.starts_with("log.") => {}
            name => {
                let _ = write!(self.fields, " {name}={value}");
            }
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => {
                let _ = write!(self.message, "{value:?}");
            }
            name if name.starts_with("log.") => {}
            name => {
                let _ = write!(self.fields, " {name}={value:?}");
            }
        }
    }
}

/// Records every event the subscriber's filter lets through.
pub(crate) struct LogTailLayer;

impl<S: tracing::Subscriber> Layer<S> for LogTailLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        let meta = event.metadata();
        let target = visitor
            .log_target
            .as_deref()
            .unwrap_or_else(|| meta.target());
        let elapsed = crate::crash_reporting::uptime().as_secs_f64();
        let mut line = format!(
            "[{elapsed:9.3}s {:5} {target}] {}{}",
            meta.level(),
            visitor.message,
            visitor.fields
        );
        if line.len() > MAX_LINE_BYTES {
            let cut = (0..=MAX_LINE_BYTES)
                .rev()
                .find(|&i| line.is_char_boundary(i))
                .unwrap_or(0);
            line.truncate(cut);
        }
        push(scrub(&line));
    }
}

/// Removes tile x/y (`x=123`, the `/z/x/y` path of a tile URL) and credential
/// query values from a log line.
pub(crate) fn scrub(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = tile_path_end(bytes, i) {
            // Keep `z`, drop `/x/y`.
            let z_start = if bytes[i] == b'/' { i + 1 } else { i };
            let z_end = z_start + digits_len(bytes, z_start);
            out.push_str(&line[i..z_end]);
            out.push('/');
            out.push_str(REDACTED);
            out.push('/');
            out.push_str(REDACTED);
            i = end;
            continue;
        }
        if let Some(value_start) = scrubbed_value_start(line, i) {
            out.push_str(&line[i..value_start]);
            out.push_str(REDACTED);
            i = value_end(bytes, value_start);
            continue;
        }
        let ch = line[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn digits_len(bytes: &[u8], start: usize) -> usize {
    bytes[start.min(bytes.len())..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}

/// The end of a tile address starting at `i`: `/z/x/y` (three numeric path
/// segments) or a bare `z/x/y` that starts a word, as maplibre logs it.
fn tile_path_end(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i).is_some_and(u8::is_ascii_digit) {
        if i > 0
            && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'.' | b'_' | b'/'))
        {
            return None;
        }
        let end = numeric_segments_end(bytes, i + digits_len(bytes, i), 2)?;
        // A bare match is exactly `z/x/y`, not the start of a longer path.
        return (bytes.get(end) != Some(&b'/')).then_some(end);
    }
    // `/z/x/y` follows a path word (`.org`, `vector`), not a number.
    if i > 0 && bytes[i - 1].is_ascii_digit() {
        return None;
    }
    numeric_segments_end(bytes, i, 3)
}

/// The end of `count` `/<digits>` segments starting at `pos`.
fn numeric_segments_end(bytes: &[u8], pos: usize, count: usize) -> Option<usize> {
    let mut end = pos;
    for _ in 0..count {
        if bytes.get(end) != Some(&b'/') {
            return None;
        }
        let n = digits_len(bytes, end + 1);
        if n == 0 {
            return None;
        }
        end += 1 + n;
    }
    Some(end)
}

/// Where the value of an `x=`/`y=` coordinate or a credential query key starts,
/// when one starts at `i`.
fn scrubbed_value_start(line: &str, i: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    // A key starts a word: the start of the line or after a non-identifier byte.
    if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        return None;
    }
    let key_len = bytes[i..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    if key_len == 0 || bytes.get(i + key_len) != Some(&b'=') {
        return None;
    }
    let key = line[i..i + key_len].to_ascii_lowercase();
    let value_start = i + key_len + 1;
    let coordinate = (key == "x" || key == "y") && digits_len(bytes, value_start) > 0;
    let secret =
        SECRET_QUERY_KEYS.contains(&key.as_str()) && value_end(bytes, value_start) > value_start;
    (coordinate || secret).then_some(value_start)
}

fn value_end(bytes: &[u8], start: usize) -> usize {
    start
        + bytes[start..]
            .iter()
            .take_while(|b| {
                !matches!(
                    b,
                    b'&' | b' ' | b'"' | b'\'' | b')' | b',' | b';' | b'#' | b'\n'
                )
            })
            .count()
}

#[cfg(test)]
mod tests {
    use super::scrub;

    #[test]
    fn coordinates_are_scrubbed_but_zoom_stays() {
        assert_eq!(
            scrub("http timeout z=16 x=60294 y=39327"),
            "http timeout z=16 x=? y=?"
        );
        assert_eq!(
            scrub("ORM render hung: worker 3 tile 'signals' z16 x=60294 y=39330 ran 61s"),
            "ORM render hung: worker 3 tile 'signals' z16 x=? y=? ran 61s"
        );
    }

    #[test]
    fn tile_url_paths_lose_x_and_y() {
        assert_eq!(
            scrub("XYZ fetch for https://tile.example.org/15/17000/10000.png gave up"),
            "XYZ fetch for https://tile.example.org/15/?/?.png gave up"
        );
    }

    #[test]
    fn bare_tile_addresses_lose_x_and_y() {
        assert_eq!(
            scrub(
                "Provided camera options returned 2 tiles, only 16/34397/22964=>16 is taken in Tile mode."
            ),
            "Provided camera options returned 2 tiles, only 16/?/?=>16 is taken in Tile mode."
        );
        // A date-like path of more than three numbers is left as it is.
        assert_eq!(
            scrub("cache 2026/12/06/01 rotated"),
            "cache 2026/12/06/01 rotated"
        );
    }

    #[test]
    fn credentials_in_query_strings_are_scrubbed() {
        assert_eq!(
            scrub(
                "fetch https://cdn.example.com/tile?style=0&z=5&x=17&y=11&accessKey=1700000000_abc%3D&v=2"
            ),
            "fetch https://cdn.example.com/tile?style=0&z=5&x=?&y=?&accessKey=?&v=2"
        );
        assert_eq!(scrub("token=abc123 failed"), "token=? failed");
    }

    #[test]
    fn ordinary_text_is_untouched() {
        let line = "worker 4 rendered 50 tiles (last: 120ms) max=3 xy=4 index=5 v8/style";
        assert_eq!(scrub(line), line);
        assert_eq!(scrub("Grünerløkka 2/3"), "Grünerløkka 2/3");
    }
}
