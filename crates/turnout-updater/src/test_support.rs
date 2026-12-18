//! A loopback HTTP server and a recording [`CommandRunner`] for tests here and in the app.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use reqwest::Url;
use semver::Version;

use crate::config::UpdaterConfig;
use crate::install::{CommandOutput, CommandRunner};
use crate::target::BundleKind;
use crate::verify::TrustedKey;

/// How long a connection waits for its request before giving up.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Read timeout of [`test_config`]. Generous so a loaded runner never trips it; tests of
/// the timeout itself lower it.
const TEST_READ_TIMEOUT: Duration = Duration::from_secs(30);
const TEST_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Version of the running app in [`test_config`]. The signed fixtures are for 1.2.3.
pub const TEST_CURRENT_VERSION: &str = "1.0.0";

/// The directory holding the signed fixtures.
#[must_use]
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// The signed fixture for this bundle and test CPU.
#[must_use]
pub fn fixture_name(bundle: BundleKind) -> &'static str {
    match bundle {
        BundleKind::App if cfg!(target_arch = "aarch64") => "Turnout_arm64.app.tar.gz",
        BundleKind::App => "Turnout.app.tar.gz",
        BundleKind::Nsis => "Turnout-setup.exe",
        BundleKind::Msi => "Turnout.msi",
        BundleKind::AppImage if cfg!(target_arch = "aarch64") => "Turnout_arm64.AppImage",
        BundleKind::AppImage => "Turnout.AppImage",
        BundleKind::Deb => "Turnout.deb",
        BundleKind::Rpm => "Turnout.rpm",
    }
}

/// The bytes of a fixture file.
///
/// # Panics
/// When the file is missing.
#[must_use]
pub fn fixture(name: &str) -> Vec<u8> {
    let path = fixtures_dir().join(name);
    std::fs::read(&path).unwrap_or_else(|err| panic!("fixture {}: {err}", path.display()))
}

/// A text fixture, trimmed.
#[must_use]
pub fn fixture_text(name: &str) -> String {
    String::from_utf8(fixture(name))
        .unwrap_or_else(|err| panic!("fixture {name} is not UTF-8: {err}"))
        .trim()
        .to_owned()
}

/// The public half of the throwaway key that signed the fixtures.
#[must_use]
pub fn test_key() -> TrustedKey {
    TrustedKey::from_tauri_base64(&fixture_text("test.pub.b64"))
        .unwrap_or_else(|err| panic!("test key: {err}"))
}

/// Settings for tests: the test key, running version [`TEST_CURRENT_VERSION`], http
/// allowed on loopback, and downloads under `download_root`.
#[must_use]
pub fn test_config(endpoint: Url, download_root: &Path) -> UpdaterConfig {
    let mut config =
        UpdaterConfig::turnout(TEST_CURRENT_VERSION).unwrap_or_else(|err| panic!("config: {err}"));
    config.endpoint = endpoint;
    config.key = test_key();
    config.download_root = download_root.to_path_buf();
    config.read_timeout = TEST_READ_TIMEOUT;
    config.connect_timeout = TEST_CONNECT_TIMEOUT;
    config.with_http_loopback(true)
}

/// A `latest.json` announcing `version` with the given `(key, url, signature)` entries.
#[must_use]
pub fn manifest_json(version: &Version, entries: &[(&str, &Url, &str)]) -> Vec<u8> {
    let platforms: serde_json::Map<String, serde_json::Value> = entries
        .iter()
        .map(|(key, url, signature)| {
            (
                (*key).to_owned(),
                serde_json::json!({ "url": url.as_str(), "signature": signature }),
            )
        })
        .collect();
    serde_json::json!({
        "version": version.to_string(),
        "notes": "",
        "pub_date": "2026-12-17T12:00:00.000Z",
        "platforms": platforms,
    })
    .to_string()
    .into_bytes()
}

/// How [`FakeServer`] answers one path.
#[derive(Clone, Debug)]
pub enum Reply {
    /// `200` with the body and its length.
    Ok(Vec<u8>),
    /// A status with an empty body.
    Status(u16),
    /// `302` to the given path on the same server.
    Redirect(String),
    /// Announces `claimed` bytes in `Content-Length`, sends the body and closes.
    WrongLength { body: Vec<u8>, claimed: u64 },
    /// No `Content-Length`: the body ends when the connection closes.
    NoLength(Vec<u8>),
    /// Announces the full length, sends `sent` bytes of the body and then holds the
    /// connection open until the server is dropped.
    Stall { body: Vec<u8>, sent: usize },
}

/// A request the server received.
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub path: String,
    /// Header names in lower case.
    pub headers: HashMap<String, String>,
}

#[derive(Default)]
struct Shared {
    routes: Mutex<HashMap<String, Reply>>,
    requests: Mutex<Vec<RecordedRequest>>,
    stopped: Mutex<bool>,
    stop: Condvar,
    shutting_down: AtomicBool,
}

/// An HTTP/1.1 server on `127.0.0.1` with canned replies per path. Unknown paths get 404.
/// Every reply closes its connection.
pub struct FakeServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl FakeServer {
    /// Binds an ephemeral port and starts serving.
    ///
    /// # Panics
    /// When no loopback port can be bound.
    #[must_use]
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|err| panic!("bind: {err}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|err| panic!("local addr: {err}"));
        let shared = Arc::new(Shared::default());
        let accept_shared = Arc::clone(&shared);
        let accept = std::thread::spawn(move || accept_loop(&listener, &accept_shared));
        Self {
            addr,
            shared,
            accept: Some(accept),
        }
    }

    /// The URL of `path` (which starts with `/`) on this server.
    ///
    /// # Panics
    /// When `path` does not form a valid URL.
    #[must_use]
    pub fn url(&self, path: &str) -> Url {
        Url::parse(&format!("http://{}{path}", self.addr))
            .unwrap_or_else(|err| panic!("url: {err}"))
    }

    /// Serves `reply` at `path`, replacing any earlier reply.
    pub fn route(&self, path: &str, reply: Reply) {
        lock(&self.shared.routes).insert(path.to_owned(), reply);
    }

    /// Every request received so far, oldest first.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.shared.requests).clone()
    }

    /// Whether any request for `path` was received.
    #[must_use]
    pub fn was_requested(&self, path: &str) -> bool {
        lock(&self.shared.requests)
            .iter()
            .any(|request| request.path == path)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.shared.shutting_down.store(true, Ordering::SeqCst);
        *lock(&self.shared.stopped) = true;
        self.shared.stop.notify_all();
        // Wakes the accept loop so it sees the flag.
        let _ = TcpStream::connect(self.addr);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        if shared.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else { continue };
        let shared = Arc::clone(shared);
        std::thread::spawn(move || {
            let _ = handle(stream, &shared);
        });
    }
}

fn handle(mut stream: TcpStream, shared: &Shared) -> io::Result<()> {
    stream.set_read_timeout(Some(REQUEST_READ_TIMEOUT))?;
    let Some(request) = read_request(&stream)? else {
        return Ok(());
    };
    let reply = lock(&shared.routes).get(&request.path).cloned();
    lock(&shared.requests).push(request);
    match reply {
        None => write_head(&mut stream, "404 Not Found", Some(0), &[]),
        Some(Reply::Ok(body)) => {
            write_head(&mut stream, "200 OK", Some(body.len() as u64), &[])?;
            stream.write_all(&body)
        }
        Some(Reply::Status(code)) => {
            write_head(&mut stream, &format!("{code} Status"), Some(0), &[])
        }
        Some(Reply::Redirect(path)) => {
            write_head(&mut stream, "302 Found", Some(0), &[("Location", &path)])
        }
        Some(Reply::WrongLength { body, claimed }) => {
            write_head(&mut stream, "200 OK", Some(claimed), &[])?;
            stream.write_all(&body)
        }
        Some(Reply::NoLength(body)) => {
            write_head(&mut stream, "200 OK", None, &[])?;
            stream.write_all(&body)
        }
        Some(Reply::Stall { body, sent }) => {
            write_head(&mut stream, "200 OK", Some(body.len() as u64), &[])?;
            stream.write_all(&body[..sent.min(body.len())])?;
            stream.flush()?;
            let mut stopped = lock(&shared.stopped);
            while !*stopped {
                stopped = shared
                    .stop
                    .wait(stopped)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            Ok(())
        }
    }
}

fn read_request(stream: &TcpStream) -> io::Result<Option<RecordedRequest>> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let Some(path) = line.split_whitespace().nth(1).map(str::to_owned) else {
        return Ok(None);
    };
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok(Some(RecordedRequest { path, headers }))
}

fn write_head(
    stream: &mut TcpStream,
    status: &str,
    length: Option<u64>,
    extra: &[(&str, &str)],
) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    if let Some(length) = length {
        let _ = write!(head, "Content-Length: {length}\r\n");
    }
    for (name, value) in extra {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())
}

/// One command a [`FakeRunner`] was asked to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedCall {
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Whether it came through [`CommandRunner::shell_execute`] (then `args` holds the
    /// parameter string).
    pub shell_execute: bool,
}

/// A [`CommandRunner`] that records every call and answers each with the same output.
/// Clones share their record.
#[derive(Clone)]
pub struct FakeRunner {
    output: CommandOutput,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl FakeRunner {
    /// Every command exits with `code` and no output.
    #[must_use]
    pub fn exiting(code: i32) -> Self {
        Self::with_output(CommandOutput {
            code: Some(code),
            stderr: String::new(),
        })
    }

    #[must_use]
    pub fn with_output(output: CommandOutput) -> Self {
        Self {
            output,
            calls: Arc::default(),
        }
    }

    #[must_use]
    pub fn calls(&self) -> Vec<RecordedCall> {
        lock(&self.calls).clone()
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<CommandOutput> {
        lock(&self.calls).push(RecordedCall {
            program: program.to_owned(),
            args: args.to_vec(),
            shell_execute: false,
        });
        Ok(self.output.clone())
    }

    fn shell_execute(&self, file: &OsStr, params: &OsStr) -> io::Result<()> {
        lock(&self.calls).push(RecordedCall {
            program: file.to_owned(),
            args: vec![params.to_owned()],
            shell_execute: true,
        });
        if self.output.success() {
            Ok(())
        } else {
            Err(io::Error::other("ShellExecuteW failed"))
        }
    }
}
