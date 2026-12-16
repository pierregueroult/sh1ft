//! The local API's socket server against a stub handler: who may call, and the socket itself.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::BoxFuture;
use sh1ft::api::server::{Caller, Handler, Limits, ServerHandle, serve, serve_with};
use sh1ft::api::tokens::{FILE, Tokens};
use sh1ft_api::{Call, ErrorCode, HelloResult, PROTOCOL_VERSION, Request, Response};

/// Answers `hello` with the caller's terminal, records every caller, and holds a `diff.get`
/// until `release` is called.
#[derive(Default)]
struct Stub {
    callers: Mutex<Vec<Caller>>,
    dead: Vec<String>,
    gate: Mutex<Option<smol::channel::Receiver<()>>>,
}

impl Handler for Stub {
    fn handle(&self, caller: Caller, call: Call) -> BoxFuture<'static, Response> {
        self.callers.lock().unwrap().push(caller.clone());
        let gate = self.gate.lock().unwrap().clone();
        async move {
            match (caller, call) {
                (Caller::Terminal(terminal), Call::Hello) => Response::success(HelloResult {
                    version: PROTOCOL_VERSION,
                    terminal,
                }),
                (_, Call::DiffGet { .. }) => {
                    if let Some(gate) = gate {
                        let _ = gate.recv().await;
                    }
                    Response::success(serde_json::json!({}))
                }
                _ => Response::failure(ErrorCode::Internal, "stub"),
            }
        }
        .boxed()
    }

    fn is_live(&self, terminal: &str) -> BoxFuture<'static, bool> {
        let live = !self.dead.iter().any(|t| t == terminal);
        async move { live }.boxed()
    }
}

struct Server {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    handle: ServerHandle,
    stub: Arc<Stub>,
    /// Bound to terminal `t1`.
    token: String,
}

fn start(stub: Stub) -> Server {
    start_with(stub, Limits::default())
}

fn start_with(stub: Stub, limits: Limits) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let (handle, stub, token) = serve_in(&dir, &socket, stub, limits);
    Server {
        _dir: dir,
        socket,
        handle,
        stub,
        token,
    }
}

fn serve_in(
    dir: &tempfile::TempDir,
    socket: &Path,
    stub: Stub,
    limits: Limits,
) -> (ServerHandle, Arc<Stub>, String) {
    let mut tokens = Tokens::load(dir.path().join(FILE));
    let token = tokens.issue();
    tokens.bind(&token, "t1").unwrap();
    let stub = Arc::new(stub);
    let handle = serve_with(
        socket.to_path_buf(),
        Arc::new(Mutex::new(tokens)),
        stub.clone(),
        limits,
    )
    .unwrap();
    (handle, stub, token)
}

fn call(socket: &Path, token: &str, call: Call) -> Response {
    let request = Request {
        version: PROTOCOL_VERSION,
        token: token.into(),
        call,
    };
    sh1ft_api::call(socket, &request, Duration::from_secs(5)).unwrap()
}

/// Sends `line` as is and reads the one reply line, if any.
fn raw(socket: &Path, line: &[u8]) -> Option<Response> {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = stream.write_all(line);
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).ok()?;
    serde_json::from_str(&reply).ok()
}

fn code(response: &Response) -> Option<ErrorCode> {
    response.error.as_ref().map(|e| e.code)
}

#[test]
fn unknown_token_refused() {
    let server = start(Stub::default());
    let response = call(&server.socket, "made-up", Call::Hello);
    assert_eq!(code(&response), Some(ErrorCode::Unauthorized));
    assert!(response.result.is_none());
    let response = call(&server.socket, "", Call::Hello);
    assert_eq!(code(&response), Some(ErrorCode::Unauthorized), "no token");
    assert!(server.stub.callers.lock().unwrap().is_empty());
}

#[test]
fn owner_word_is_not_a_token() {
    let server = start(Stub::default());
    let response = call(&server.socket, "owner", Call::Hello);
    assert_eq!(code(&response), Some(ErrorCode::Unauthorized));
    call(&server.socket, &server.token, Call::Hello);
    let callers = server.stub.callers.lock().unwrap();
    assert_eq!(*callers, [Caller::Terminal("t1".into())]);
}

#[test]
fn hello_names_the_terminal() {
    let server = start(Stub::default());
    let response = call(&server.socket, &server.token, Call::Hello);
    assert!(response.error.is_none(), "{response:?}");
    let hello: HelloResult = serde_json::from_value(response.result.unwrap()).unwrap();
    assert_eq!(
        hello,
        HelloResult {
            version: PROTOCOL_VERSION,
            terminal: "t1".into()
        }
    );
}

#[test]
fn socket_is_0600() {
    let server = start(Stub::default());
    let mode = std::fs::metadata(&server.socket)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let left: Vec<_> = std::fs::read_dir(server.socket.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != "api.sock" && n != FILE)
        .collect();
    assert!(left.is_empty(), "no temporary socket left: {left:?}");
}

#[test]
fn stale_socket_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    // A socket left by a run that died: nobody listens on it any more.
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let (_handle, _stub, token) = serve_in(&dir, &socket, Stub::default(), Limits::default());
    let response = call(&socket, &token, Call::Hello);
    assert!(response.error.is_none(), "{response:?}");
}

#[test]
fn live_socket_is_not_taken() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let _other = UnixListener::bind(&socket).unwrap();
    let tokens = Tokens::load(dir.path().join(FILE));
    let result = serve(
        socket.clone(),
        Arc::new(Mutex::new(tokens)),
        Arc::new(Stub::default()),
    );
    assert_eq!(
        result.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::AddrInUse)
    );
}

#[test]
fn symlink_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::write(&target, "keep").unwrap();
    let socket = dir.path().join("api.sock");
    std::os::unix::fs::symlink(&target, &socket).unwrap();
    let tokens = Tokens::load(dir.path().join(FILE));
    let result = serve(
        socket.clone(),
        Arc::new(Mutex::new(tokens)),
        Arc::new(Stub::default()),
    );
    assert!(result.is_err());
    assert!(std::fs::symlink_metadata(&socket).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn other_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    std::fs::write(&socket, "keep").unwrap();
    let tokens = Tokens::load(dir.path().join(FILE));
    let result = serve(
        socket.clone(),
        Arc::new(Mutex::new(tokens)),
        Arc::new(Stub::default()),
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&socket).unwrap(), "keep");
}

#[test]
fn dead_terminal_refused() {
    let server = start(Stub {
        dead: vec!["t1".into()],
        ..Stub::default()
    });
    let response = call(&server.socket, &server.token, Call::Hello);
    assert_eq!(code(&response), Some(ErrorCode::Unauthorized));
    assert!(server.stub.callers.lock().unwrap().is_empty());
}

#[test]
fn wrong_version_refused() {
    let server = start(Stub::default());
    let line = format!(
        "{{\"version\":{},\"token\":\"{}\",\"method\":\"hello\"}}\n",
        PROTOCOL_VERSION + 1,
        server.token
    );
    let response = raw(&server.socket, line.as_bytes()).unwrap();
    assert_eq!(code(&response), Some(ErrorCode::VersionMismatch));
    // A later version may change the call's shape: the version is checked first.
    let line = format!(
        "{{\"version\":99,\"token\":\"{}\",\"call\":[]}}\n",
        server.token
    );
    let response = raw(&server.socket, line.as_bytes()).unwrap();
    assert_eq!(code(&response), Some(ErrorCode::VersionMismatch));
}

#[test]
fn malformed_request_refused() {
    let server = start(Stub::default());
    let response = raw(&server.socket, b"not json\n").unwrap();
    assert_eq!(code(&response), Some(ErrorCode::BadRequest));
    let line = format!(
        "{{\"version\":{PROTOCOL_VERSION},\"token\":\"{}\",\"method\":\"nope\"}}\n",
        server.token
    );
    let response = raw(&server.socket, line.as_bytes()).unwrap();
    assert_eq!(code(&response), Some(ErrorCode::BadRequest));
}

#[test]
fn long_line_refused() {
    let server = start(Stub::default());
    let mut line = vec![b' '; 64 * 1024 + 1];
    line.push(b'\n');
    let response = raw(&server.socket, &line).unwrap();
    let error = response.error.unwrap();
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert_eq!(error.message, "the request is over 65536 bytes");
    assert!(server.stub.callers.lock().unwrap().is_empty());
}

#[test]
fn silent_client_is_dropped() {
    let limits = Limits {
        read_deadline: Duration::from_millis(200),
        ..Limits::default()
    };
    let server = start_with(Stub::default(), limits);
    let mut stream = UnixStream::connect(&server.socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let start = Instant::now();
    let mut rest = Vec::new();
    // Nothing sent: the server closes the connection once the deadline passes.
    stream.read_to_end(&mut rest).unwrap();
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[test]
fn one_request_per_connection() {
    let server = start(Stub::default());
    let hello = serde_json::to_string(&Request {
        version: PROTOCOL_VERSION,
        token: server.token.clone(),
        call: Call::Hello,
    })
    .unwrap();
    let mut stream = UnixStream::connect(&server.socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(format!("{hello}\n{hello}\n").as_bytes())
        .unwrap();
    let mut all = String::new();
    stream.read_to_string(&mut all).unwrap();
    assert_eq!(all.lines().count(), 1, "{all}");
}

#[test]
fn work_in_flight_is_counted() {
    let (open, gate) = smol::channel::bounded::<()>(1);
    let server = start(Stub {
        gate: Mutex::new(Some(gate)),
        ..Stub::default()
    });
    assert_eq!(server.handle.in_flight(), 0);
    let socket = server.socket.clone();
    let token = server.token.clone();
    let caller =
        std::thread::spawn(move || call(&socket, &token, Call::DiffGet { cwd: "/".into() }));
    let start = Instant::now();
    while server.handle.in_flight() == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "never in flight");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.handle.in_flight(), 1);
    // Held: the wait gives up at its deadline.
    let start = Instant::now();
    smol::block_on(server.handle.settled(Duration::from_millis(200)));
    assert!(start.elapsed() >= Duration::from_millis(200));
    assert_eq!(server.handle.in_flight(), 1);
    open.send_blocking(()).unwrap();
    let response = caller.join().unwrap();
    assert!(response.error.is_none(), "{response:?}");
    // Released: the wait returns as soon as the answer is out.
    let start = Instant::now();
    smol::block_on(server.handle.settled(Duration::from_secs(5)));
    assert!(start.elapsed() < Duration::from_secs(4), "still in flight");
    assert_eq!(server.handle.in_flight(), 0);
}
