//! One Turnout per machine.
//!
//! The first instance listens on [`INSTANCE_PORT`] on localhost and greets every
//! connection with `turnout-instance 1 <pid>`. A second launch connects, checks
//! the greeting, sends `show` and exits once the first answers `ok`, so the
//! first instance brings its window forward. Every line is newline-terminated
//! ASCII. The tile ports are fixed per machine as well, so a second copy could
//! never serve NIMBY Rails anyway.
//!
//! A Tauri build of Turnout (v0.8.x and older) has no such listener but holds
//! the ORM port. When it serves Turnout’s ORM `TileJSON` without a handshake, it
//! is still running and this one stops with [`LEGACY_MESSAGE`].

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use gpui_kit::{App, AsyncApp};

use crate::backend::{INSTANCE_PORT, ORM_PORT};
use crate::channel::{Receiver, Sender, channel};

/// The first part of the listener's greeting; the process id follows.
const GREETING: &str = "turnout-instance 1 ";
const SHOW: &str = "show";
const OK: &str = "ok";
/// Local connections are answered or refused at once, so this only matters
/// for a port that drops packets.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
/// Long enough for a first instance that is busy starting up.
const READ_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_LINE_BYTES: u64 = 64;
const MAX_TILEJSON_REPLY: u64 = 4096;
const LISTENER_THREAD: &str = "turnout-instance";

/// Shown when a Tauri build of Turnout still holds the ORM port.
pub const LEGACY_MESSAGE: &str = "An older Turnout is still running. Quit it from its tray icon.";

/// The outcome of [`claim`].
pub enum Claim {
    /// This is the only Turnout. Keep the listener for [`serve`].
    First(Listener),
    /// Another instance was asked to show its window. Exit.
    Forwarded,
    /// An old Tauri Turnout is running. Show [`LEGACY_MESSAGE`] and exit.
    Legacy,
    /// The instance port is held by something that isn't Turnout. Run anyway;
    /// the tile servers report their own port conflicts.
    Unavailable(io::Error),
}

/// What a second launch asks of the first instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Show,
}

/// The first instance's listener. Its thread answers handshakes and queues
/// each request for [`serve`].
pub struct Listener {
    requests: Receiver<Request>,
}

/// Claims the instance for this process on the fixed ports.
pub fn claim() -> Claim {
    claim_at(loopback(INSTANCE_PORT), loopback(ORM_PORT))
}

/// [`claim`] on the given instance and legacy ORM addresses.
pub fn claim_at(instance: SocketAddr, legacy_orm: SocketAddr) -> Claim {
    if forward_show(instance).is_ok() {
        return Claim::Forwarded;
    }
    if serves_turnout_tiles(legacy_orm).unwrap_or(false) {
        return Claim::Legacy;
    }
    match TcpListener::bind(instance) {
        Ok(listener) => Listener::start(listener).map_or_else(Claim::Unavailable, Claim::First),
        // Another instance may have bound the port between the two steps.
        Err(_) if forward_show(instance).is_ok() => Claim::Forwarded,
        Err(error) => Claim::Unavailable(error),
    }
}

/// Applies every request the listener receives for as long as the app runs.
pub fn serve(mut listener: Listener, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(request) = listener.requests.recv().await {
            cx.update(|cx| apply(request, cx));
        }
    })
    .detach();
}

fn apply(request: Request, cx: &mut App) {
    match request {
        Request::Show => crate::window::main::show(cx),
    }
}

fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// v0.8.0 serves a small JSON document. HTTP/1.0 closes the connection after
/// the response. Bound the whole probe even if the port belongs to a slow peer.
fn serves_turnout_tiles(addr: SocketAddr) -> io::Result<bool> {
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    write!(
        stream,
        "GET /orm/tilejson.json HTTP/1.0\r\nHost: {addr}\r\n\r\n"
    )?;
    let mut response = String::new();
    Handshake {
        stream: &stream,
        deadline,
    }
    .take(MAX_TILEJSON_REPLY)
    .read_to_string(&mut response)?;
    let Some((headers, body)) = response.split_once("\r\n\r\n") else {
        return Ok(false);
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return Ok(false);
    };
    Ok(headers.lines().next().is_some_and(|status| {
        status.starts_with("HTTP/") && status.split_whitespace().nth(1) == Some("200")
    }) && json["tilejson"] == "3.0.0"
        && json["name"] == "OpenRailwayMap orm"
        && json["tiles"][0] == format!("http://{addr}/orm/{{z}}/{{y}}/{{x}}.png"))
}

/// Asks the instance at `addr` to show its window. Fails when nothing listens
/// there or the listener isn't Turnout.
fn forward_show(addr: SocketAddr) -> io::Result<()> {
    let deadline = Instant::now() + READ_TIMEOUT;
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    let mut reader = BufReader::new(Handshake {
        stream: &stream,
        deadline,
    });
    let pid = parse_greeting(&read_line(&mut reader)?)?;
    allow_foreground(pid);
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    writeln!(&stream, "{SHOW}")?;
    match read_line(&mut reader)?.as_str() {
        OK => Ok(()),
        other => Err(protocol_error(format!("unexpected reply {other:?}"))),
    }
}

fn parse_greeting(line: &str) -> io::Result<u32> {
    line.strip_prefix(GREETING)
        .and_then(|pid| pid.parse().ok())
        .ok_or_else(|| protocol_error(format!("not a Turnout greeting: {line:?}")))
}

struct Handshake<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

impl Read for Handshake<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.stream.read(buf)
    }
}

fn read_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    reader.take(MAX_LINE_BYTES).read_line(&mut line)?;
    if !line.ends_with('\n') || !line.is_ascii() {
        return Err(protocol_error(
            "invalid or unterminated handshake line".to_owned(),
        ));
    }
    Ok(line.trim_end().to_owned())
}

fn protocol_error(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Lets the first instance take the foreground when it shows its window.
/// Windows refuses that to a background process unless the foreground one
/// allows it.
#[cfg(windows)]
fn allow_foreground(pid: u32) {
    // SAFETY: AllowSetForegroundWindow takes a plain process id and touches no
    // memory of ours. A failure only means the window may not come forward.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
    }
}

#[cfg(not(windows))]
fn allow_foreground(_pid: u32) {}

impl Listener {
    /// Answers handshakes on `listener` from a thread of its own.
    fn start(listener: TcpListener) -> io::Result<Self> {
        let (sender, requests) = channel();
        std::thread::Builder::new()
            .name(LISTENER_THREAD.to_owned())
            .spawn(move || accept_loop(&listener, &sender))?;
        Ok(Self { requests })
    }
}

fn accept_loop(listener: &TcpListener, requests: &Sender<Request>) {
    for stream in listener.incoming() {
        let result = stream.and_then(|stream| answer(&stream, requests));
        if let Err(error) = result {
            tracing::debug!("instance handshake failed: {error}");
        }
    }
}

/// Greets one connection and queues the request it sends.
fn answer(stream: &TcpStream, requests: &Sender<Request>) -> io::Result<()> {
    let deadline = Instant::now() + READ_TIMEOUT;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    writeln!(&*stream, "{GREETING}{}", std::process::id())?;
    let mut reader = BufReader::new(Handshake { stream, deadline });
    match read_line(&mut reader)?.as_str() {
        SHOW => requests.send(Request::Show),
        other => return Err(protocol_error(format!("unknown request {other:?}"))),
    }
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    writeln!(&*stream, "{OK}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address nothing listens on: a port the OS just handed out and took back.
    fn closed_addr() -> SocketAddr {
        TcpListener::bind(loopback(0))
            .and_then(|listener| listener.local_addr())
            .expect("ephemeral port")
    }

    fn first_instance() -> (SocketAddr, Listener) {
        let listener = TcpListener::bind(loopback(0)).expect("bind instance port");
        let addr = listener.local_addr().expect("local addr");
        (addr, Listener::start(listener).expect("listener thread"))
    }

    #[test]
    fn a_second_launch_forwards_show_to_the_first() {
        let (addr, mut first) = first_instance();
        assert!(matches!(claim_at(addr, closed_addr()), Claim::Forwarded));
        assert_eq!(first.requests.try_recv(), Some(Request::Show));
    }

    #[test]
    fn the_first_launch_claims_a_free_port() {
        let addr = closed_addr();
        let Claim::First(_listener) = claim_at(addr, closed_addr()) else {
            panic!("a free port should be claimed");
        };
        assert!(matches!(claim_at(addr, closed_addr()), Claim::Forwarded));
    }

    #[test]
    fn a_silent_orm_port_does_not_prevent_startup() {
        let foreign = TcpListener::bind(loopback(0)).expect("bind port");
        assert!(matches!(
            claim_at(loopback(0), foreign.local_addr().expect("foreign address")),
            Claim::First(_)
        ));
    }

    #[test]
    fn an_old_turnout_answers_with_its_orm_tile_template() {
        let old_turnout = TcpListener::bind(loopback(0)).expect("bind legacy port");
        let legacy = old_turnout.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = old_turnout.accept().expect("accept");
            let mut request = BufReader::new(&stream);
            assert_eq!(
                read_line(&mut request).expect("request line"),
                "GET /orm/tilejson.json HTTP/1.0"
            );
            while !read_line(&mut request).expect("request header").is_empty() {}
            let body = serde_json::json!({
                "tilejson":"3.0.0", "name":"OpenRailwayMap orm",
                "tiles":[format!("http://{legacy}/orm/{{z}}/{{y}}/{{x}}.png")]
            });
            write!(
                stream,
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}"
            )
            .expect("reply");
        });
        assert!(matches!(claim_at(loopback(0), legacy), Claim::Legacy));
        server.join().expect("legacy server");
    }

    #[test]
    fn a_foreign_program_on_the_instance_port_is_not_turnout() {
        let foreign = TcpListener::bind(loopback(0)).expect("bind foreign port");
        let addr = foreign.local_addr().expect("local addr");
        let banner = foreign.try_clone().expect("clone listener");
        std::thread::spawn(move || {
            for stream in banner.incoming().flatten() {
                writeln!(&stream, "SSH-2.0-OpenSSH_9.9").ok();
            }
        });
        assert!(matches!(
            claim_at(addr, closed_addr()),
            Claim::Unavailable(_)
        ));
        drop(foreign);
    }

    #[test]
    fn handshake_lines_are_bounded_and_terminated() {
        assert_eq!(
            remaining(Instant::now())
                .expect_err("expired deadline")
                .kind(),
            io::ErrorKind::TimedOut
        );
        for bytes in [b"show".as_slice(), &[b'a'; 128], b"ok\n"] {
            let mut line = bytes.to_vec();
            if line.len() == 128 {
                line.push(b'\n');
            }
            let read = read_line(&mut line.as_slice());
            assert_eq!(read.is_ok(), bytes == b"ok\n");
        }
    }

    #[test]
    fn greetings_carry_the_process_id() {
        assert_eq!(parse_greeting("turnout-instance 1 4242").ok(), Some(4242));
        assert!(parse_greeting("turnout-instance 2 4242").is_err());
        assert!(parse_greeting("HTTP/1.1 400 Bad Request").is_err());
    }
}

#[cfg(all(test, feature = "test-support"))]
mod gpui_tests {
    use gpui_kit::{AppContext, TestAppContext, VisualTestContext};

    use super::*;
    use crate::testing;
    use crate::window::main;

    #[gpui_kit::test]
    fn a_second_instance_focuses_the_first(cx: &mut TestAppContext) {
        testing::init_app(cx);
        cx.update(main::show);
        cx.run_until_parked();
        let window = cx
            .update(main::open_handle)
            .expect("the main window opened");
        VisualTestContext::from_window(window, cx).deactivate_window();
        let is_active = |cx: &mut TestAppContext| {
            cx.update_window(window, |_, window, _| window.is_window_active())
                .expect("the window is open")
        };
        assert!(!is_active(cx));

        let listener = TcpListener::bind(loopback(0)).expect("bind instance port");
        let addr = listener.local_addr().expect("local addr");
        let first = Listener::start(listener).expect("listener thread");
        let legacy = TcpListener::bind(loopback(0))
            .and_then(|probe| probe.local_addr())
            .expect("ephemeral port");
        let second = std::thread::spawn(move || claim_at(addr, legacy))
            .join()
            .expect("second launch");
        assert!(matches!(second, Claim::Forwarded));
        // GPUI's test scheduler rejects wakes from other threads, so the first
        // instance starts serving after the request is queued: its first poll
        // finds it without a wake.
        cx.update(|cx| serve(first, cx));
        cx.run_until_parked();

        assert_eq!(cx.windows().len(), 1, "no second window");
        assert!(is_active(cx), "the first instance's window came forward");
    }
}
