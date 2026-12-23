//! What the page tests share: the shipped Chromium, a throwaway profile, a local HTTP server on
//! 127.0.0.1 and an HTTPS server on a certificate made at test time.

#![allow(
    dead_code,
    reason = "each test binary uses its own part of the support"
)]

use serde_json::{Value, json};
use sh1ft_browser::{Browser, Event, Recorder, TaskRecord, Viewport};

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// `future`, or a panic after `limit`.
pub async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> T {
    smol::future::or(future, async {
        smol::Timer::after(limit).await;
        panic!("nothing within {limit:?}")
    })
    .await
}

/// A browser on the shipped Chromium, at the default viewport, with a record of its own whose
/// counters live in the profile folder.
pub async fn start(profile: &Profile) -> Browser {
    let record = Arc::new(TaskRecord::open(profile.0.join("counters.json")));
    within(
        Duration::from_secs(30),
        Browser::start(&chromium(), &profile.0, Viewport::DEFAULT, record),
    )
    .await
    .expect("start")
}

/// Records nothing.
pub struct NoRecord;

impl Recorder for NoRecord {
    fn record(&self, _event: &Event) {}
}

pub fn no_record() -> Arc<dyn Recorder> {
    Arc::new(NoRecord)
}

/// The value of `expression` in the page.
pub async fn evaluate(browser: &Browser, expression: &str) -> Value {
    let reply = browser
        .cdp()
        .call(
            Some(browser.page().session()),
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true}),
        )
        .await
        .expect("Runtime.evaluate");
    reply["result"]["value"].clone()
}

/// `SH1FT_CHROMIUM`, else the release `cargo xtask chromium` unpacked for the pinned tag.
pub fn chromium() -> PathBuf {
    if let Some(path) = std::env::var_os("SH1FT_CHROMIUM") {
        return PathBuf::from(path);
    }
    let pin =
        std::fs::read_to_string(root().join("xtask/chromium.toml")).expect("xtask/chromium.toml");
    let tag = pin
        .lines()
        .find_map(|line| line.strip_prefix("tag = \"")?.strip_suffix('"'))
        .expect("a tag line in xtask/chromium.toml");
    let exe = root().join(format!(
        "target/chromium/{tag}/Chromium.app/Contents/MacOS/Chromium"
    ));
    assert!(
        exe.is_file(),
        "no Chromium at {}: run cargo xtask chromium",
        exe.display()
    );
    exe
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A folder of this test run under target/, removed with its value.
fn scratch(name: &str) -> PathBuf {
    let dir = root()
        .join("target/sh1ft-browser-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch folder");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
    dir
}

/// A fresh profile folder, removed once no Chromium uses it.
pub struct Profile(pub PathBuf);

impl Profile {
    pub fn new(test: &str) -> Profile {
        Profile(scratch(&format!("page-{test}")))
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A Chromium still exiting would write the folder back after its removal.
        let gone = wait_until_gone(&self.0, Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            assert!(gone, "a Chromium outlived the test on {}", self.0.display());
        }
    }
}

/// Pids whose command line names the folder.
fn processes_of(dir: &Path) -> String {
    let out = Command::new("pgrep")
        .arg("-f")
        .arg(dir)
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn wait_until_gone(dir: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if processes_of(dir).is_empty() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    processes_of(dir).is_empty()
}

/// A port nothing listens on now.
pub fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|l| l.local_addr())
        .expect("a free port")
        .port()
}

/// The address this machine leaves by toward the outside: never loopback, and none of the
/// three hosts whose certificate errors are accepted. Found with a UDP `connect`, which sends
/// nothing and only picks the route.
pub fn lan_ipv4() -> Ipv4Addr {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).expect("udp socket");
    let routed = socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9));
    let address = routed.and_then(|()| socket.local_addr());
    let ip = match address {
        Ok(std::net::SocketAddr::V4(v4)) => *v4.ip(),
        other => panic!(
            "this test needs a non-loopback IPv4 address (a network interface with a default \
             route), found none: {other:?}"
        ),
    };
    assert!(
        !ip.is_loopback() && !ip.is_unspecified(),
        "this test needs a non-loopback IPv4 address, the route gave {ip}"
    );
    ip
}

/// Serves `tests/fixtures` over HTTP on 127.0.0.1, plus `/never.png` (headers, then nothing,
/// until the server stops), `/hang` (no answer at all), `/redirect?to=<url>` (a 302),
/// `/late/<fixture>` (the connection accepted, the fixture served 2 s later), `/status/<n>`
/// (that status, `status <n>` as text), `/cookie` (a `Set-Cookie` of `COOKIE`), `/echo` (the
/// request's body sent back as JSON) and `/pixel.png` (the bytes of `PIXEL`).
pub struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start() -> Server {
        Server::start_after(Duration::ZERO)
    }

    /// Takes a free port now and starts listening on it only after `delay`.
    pub fn start_after(delay: Duration) -> Server {
        let port = free_port();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (bound_tx, bound_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < delay && !flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("bind");
            listener.set_nonblocking(true).expect("nonblocking");
            let _ = bound_tx.send(());
            accept_loop(&listener, &flag);
        });
        if delay.is_zero() {
            bound_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the server bound its port");
        }
        Server {
            port,
            stop,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self, path: &str) -> String {
        self.url_on("127.0.0.1", path)
    }

    /// The same server under another host name: `localhost` is another site than `127.0.0.1`.
    pub fn url_on(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept_loop(listener: &TcpListener, stop: &Arc<AtomicBool>) {
    let mut connections = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let stop = stop.clone();
                connections.push(std::thread::spawn(move || serve(stream, &stop)));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    for connection in connections {
        let _ = connection.join();
    }
}

/// What `/cookie` sets.
pub const COOKIE: &str = "session=brumelonde-7f3a; Path=/; HttpOnly";

/// What `/pixel.png` serves: not a whole PNG, bytes that are not UTF-8.
pub const PIXEL: [u8; 8] = [0x89, b'P', b'N', b'G', 0, 1, 2, 0xff];

/// A reply with `status`, the extra header lines (each ending with CRLF) and `body`.
fn reply(status: &str, extra: &str, kind: &str, body: &[u8]) -> Vec<u8> {
    let mut reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend_from_slice(body);
    reply
}

/// The body after the head in `request`, read on to its `Content-Length`.
fn request_body(stream: &mut TcpStream, request: &[u8]) -> Vec<u8> {
    let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Vec::new();
    };
    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = request[end + 4..].to_vec();
    let mut chunk = [0u8; 4096];
    while body.len() < length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(length);
    body
}

fn serve(mut stream: TcpStream, stop: &AtomicBool) {
    // An accepted socket inherits the listener's non-blocking mode on macOS.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&request);
    let target = head.split(' ').nth(1).unwrap_or("/").to_owned();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let path = match path.strip_prefix("/late/") {
        Some(fixture) => {
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
            fixture
        }
        None => path,
    };
    if let Some(code) = path.strip_prefix("/status/") {
        let code: u16 = code.parse().unwrap_or(500);
        let body = format!("status {code}");
        let status = format!("{code} Status");
        let _ = stream.write_all(&reply(
            &status,
            "",
            "text/plain; charset=utf-8",
            body.as_bytes(),
        ));
        return;
    }
    match path {
        "/cookie" => {
            let extra = format!("Set-Cookie: {COOKIE}\r\n");
            let _ = stream.write_all(&reply("200 OK", &extra, "text/plain", b"ok"));
        }
        "/echo" => {
            let body = request_body(&mut stream, &request);
            let _ = stream.write_all(&reply("200 OK", "", "application/json", &body));
        }
        "/pixel.png" => {
            let _ = stream.write_all(&reply("200 OK", "", "image/png", &PIXEL));
        }
        "/never.png" => {
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 100000\r\n\r\n",
            );
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        "/hang" => {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        "/redirect" => {
            let to = query.strip_prefix("to=").unwrap_or("/");
            let reply = format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(reply.as_bytes());
        }
        _ => {
            let name = path.trim_start_matches('/');
            let safe = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
                && !name.contains("..");
            let body = safe
                .then(|| std::fs::read(fixtures().join(name)).ok())
                .flatten();
            let reply = match body {
                Some(body) => {
                    // A worker's script must be served as JavaScript.
                    let kind = if name.ends_with(".js") {
                        "text/javascript"
                    } else {
                        "text/html"
                    };
                    let extra = fixture_headers(name);
                    let mut reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    reply.extend_from_slice(&body);
                    reply
                }
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            };
            let _ = stream.write_all(&reply);
        }
    }
}

/// The headers a fixture is served with besides the usual ones, each ending with CRLF.
fn fixture_headers(name: &str) -> &'static str {
    match name {
        "csp.html" => "Content-Security-Policy: script-src 'self'\r\n",
        _ => "",
    }
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// `openssl s_server -WWW` on a self-signed certificate for `localhost`, made at test time.
/// The system's LibreSSL takes a port only, so it listens on every interface; it serves a
/// copy of one fixture (`index.html` unless told) and nothing else, the key sits outside the
/// served folder.
pub struct TlsServer {
    port: u16,
    child: Child,
    dir: PathBuf,
}

const OPENSSL: &str = "/usr/bin/openssl";

impl TlsServer {
    pub fn start(test: &str) -> TlsServer {
        TlsServer::serving(test, "index.html")
    }

    /// Serves `fixture` at `/<fixture>`.
    pub fn serving(test: &str, fixture: &str) -> TlsServer {
        let dir = scratch(&format!("tls-{test}"));
        let served = dir.join("www");
        std::fs::create_dir(&served).expect("www");
        std::fs::copy(fixtures().join(fixture), served.join(fixture)).expect("copy");
        let made = Command::new(OPENSSL)
            .args([
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            ])
            .args([
                "-subj",
                "/CN=localhost",
                "-keyout",
                "key.pem",
                "-out",
                "cert.pem",
            ])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("openssl req");
        assert!(made.success(), "openssl could not make a certificate");
        let port = free_port();
        let child = Command::new(OPENSSL)
            .args(["s_server", "-quiet", "-WWW", "-accept", &port.to_string()])
            .args(["-cert", "../cert.pem", "-key", "../key.pem"])
            .current_dir(&served)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("openssl s_server");
        let server = TlsServer { port, child, dir };
        let deadline = Instant::now() + Duration::from_secs(5);
        while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
            assert!(Instant::now() < deadline, "s_server never listened");
            std::thread::sleep(Duration::from_millis(50));
        }
        server
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Width and height from a PNG's IHDR chunk.
pub fn png_size(png: &[u8]) -> (u32, u32) {
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    let width = u32::from_be_bytes(png[16..20].try_into().expect("width"));
    let height = u32::from_be_bytes(png[20..24].try_into().expect("height"));
    (width, height)
}

/// Width and height from a JPEG's start-of-frame marker, baseline (SOF0) or progressive (SOF2).
pub fn jpeg_size(jpeg: &[u8]) -> (u32, u32) {
    assert!(jpeg.starts_with(&[0xff, 0xd8]), "not a JPEG");
    let mut at = 2;
    while at + 9 <= jpeg.len() {
        assert_eq!(jpeg[at], 0xff, "no marker at {at}");
        let marker = jpeg[at + 1];
        let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        if marker == 0xc0 || marker == 0xc2 {
            let height = u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]);
            let width = u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]);
            return (u32::from(width), u32::from(height));
        }
        at += 2 + length;
    }
    panic!("no SOF0 or SOF2 marker")
}
