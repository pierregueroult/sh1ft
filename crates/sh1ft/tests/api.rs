//! The local API's socket server against a stub handler: who may call, and the socket itself.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::BoxFuture;
use sh1ft::api::server::{Caller, Handler, Limits, Pane, ServerHandle, serve, serve_with};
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
                (Caller::Terminal(Pane { terminal, .. }), Call::Hello) => {
                    Response::success(HelloResult {
                        version: PROTOCOL_VERSION,
                        terminal,
                    })
                }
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
    assert_eq!(
        *callers,
        [Caller::Terminal(Pane::new("t1", server.token.clone()))]
    );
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

/// The quit's wait sees a merge request that starts while it waits on other API work, and says
/// so at once (`on_mr_seen`, once), then waits for it.
#[test]
fn quit_wait_announces_a_merge_request_seen_later() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (open, gate) = smol::channel::bounded::<()>(1);
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("api.sock");
    let stub = Stub {
        gate: Mutex::new(Some(gate)),
        ..Stub::default()
    };
    let (handle, _stub, token) = serve_in(&dir, &socket, stub, Limits::default());
    let handle = Arc::new(handle);
    let held = {
        let socket = socket.clone();
        std::thread::spawn(move || call(&socket, &token, Call::DiffGet { cwd: "/".into() }))
    };
    let start = Instant::now();
    while handle.in_flight() == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "never in flight");
        std::thread::sleep(Duration::from_millis(10));
    }
    let jobs = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(AtomicUsize::new(0));
    let waiting = {
        let (handle, jobs, seen) = (handle.clone(), jobs.clone(), seen.clone());
        std::thread::spawn(move || {
            smol::block_on(sh1ft::window::api_work_settled(
                Some(handle),
                Some(jobs),
                || {
                    seen.fetch_add(1, Ordering::SeqCst);
                },
            ));
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(seen.load(Ordering::SeqCst), 0, "no merge request yet");
    jobs.store(1, Ordering::SeqCst);
    let start = Instant::now();
    while seen.load(Ordering::SeqCst) == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "never announced");
        std::thread::sleep(Duration::from_millis(10));
    }
    open.send_blocking(()).unwrap();
    assert!(held.join().unwrap().error.is_none());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!waiting.is_finished(), "the merge request is still at work");
    jobs.store(0, Ordering::SeqCst);
    waiting.join().unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

/// Past the cap, a connection waits for a slot instead of being refused.
#[test]
fn connections_over_the_cap_wait() {
    let (open, gate) = smol::channel::bounded::<()>(1);
    let limits = Limits {
        max_connections: 1,
        ..Limits::default()
    };
    let server = start_with(
        Stub {
            gate: Mutex::new(Some(gate)),
            ..Stub::default()
        },
        limits,
    );
    let (socket, token) = (server.socket.clone(), server.token.clone());
    let held = std::thread::spawn(move || call(&socket, &token, Call::DiffGet { cwd: "/".into() }));
    let start = Instant::now();
    while server.handle.in_flight() == 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "never in flight");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (socket, token) = (server.socket.clone(), server.token.clone());
    let (done, answered) = std::sync::mpsc::channel();
    let waiting = std::thread::spawn(move || {
        let response = call(&socket, &token, Call::Hello);
        let _ = done.send(());
        response
    });
    assert!(
        answered.recv_timeout(Duration::from_millis(300)).is_err(),
        "answered while the only slot was taken"
    );
    open.send_blocking(()).unwrap();
    assert!(held.join().unwrap().error.is_none());
    let response = waiting.join().unwrap();
    assert!(response.error.is_none(), "{response:?}");
}

#[test]
fn default_cap_is_64() {
    assert_eq!(Limits::default().max_connections, 64);
}

// The app's handler behind the socket: the task's folder against the token's repository.

mod app {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, Mutex, Once};

    use std::os::unix::fs::PermissionsExt;

    use sh1ft::api::handlers::{AppHandler, UI_QUEUE, UiRequest};
    use sh1ft::api::mr::ForgeAccess;
    use sh1ft::api::server::{ServerHandle, serve};
    use sh1ft::api::tokens::{FILE, Tokens};
    use sh1ft_api::{ApiError, Call, DiffGetResult, ErrorCode, MrOpenResult, Response};
    use sh1ft_forge::{MemoryStore, TokenStore};

    use super::{call, code};

    /// Variables a git hook exports that would redirect `git -C` to the hook's repository.
    const REPO_VARS: [&str; 3] = ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"];

    /// Keeps the owner's git config out of the handler's own `git` calls.
    fn isolate() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: runs once, before any test of this module runs git; the server tests of
            // this file read no environment.
            unsafe {
                std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
                std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
                for var in REPO_VARS {
                    std::env::remove_var(var);
                }
            }
        });
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Hôtel Vaulnaire",
                "-c",
                "user.email=vaulnaire@example.invalid",
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove(REPO_VARS[0])
            .env_remove(REPO_VARS[1])
            .env_remove(REPO_VARS[2])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository `name` in `parent` with one commit, then an uncommitted edit.
    fn repo(parent: &Path, name: &str) -> PathBuf {
        let path = parent.join(name);
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        std::fs::write(path.join("rooms.txt"), "Chambre 11\n").unwrap();
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "list the rooms"]);
        std::fs::write(path.join("rooms.txt"), "Chambre 11\nChambre 12\n").unwrap();
        path
    }

    struct App {
        dir: tempfile::TempDir,
        socket: PathBuf,
        tokens: Arc<Mutex<Tokens>>,
        /// Bound to terminal `t1`.
        token: String,
        _server: ServerHandle,
    }

    /// The terminal the stub window starts for the first `child.run`; the next are `c2`, `c3`...
    const CHILD: &str = "c1";

    /// What the stub window answers a diff view request: it has no view to open.
    fn not_available() -> ApiError {
        ApiError {
            code: ErrorCode::Internal,
            message: "not available yet".into(),
            detail: None,
        }
    }

    /// The app's handler on a socket, with a window that says `t1` runs, spawned in `spawn`.
    fn start(spawn: impl Fn(&Path) -> Option<PathBuf>) -> App {
        start_with_forge(spawn, no_forge())
    }

    /// No token for any host, and no GitLab to reach.
    fn no_forge() -> ForgeAccess {
        ForgeAccess {
            store: Arc::new(MemoryStore::new()),
            connect: Arc::new(|_, _| Err(sh1ft_forge::ForgeError::Network)),
        }
    }

    /// As [`start`], the handler reaching GitLab through `forge`.
    fn start_with_forge(spawn: impl Fn(&Path) -> Option<PathBuf>, forge: ForgeAccess) -> App {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let mut tokens = Tokens::load(dir.path().join(FILE));
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        let tokens = Arc::new(Mutex::new(tokens));
        let (ui, requests) = smol::channel::bounded(UI_QUEUE);
        let spawned = spawn(dir.path());
        let window_tokens = tokens.clone();
        std::thread::spawn(move || {
            // The children started, by terminal, with the folder each started in.
            let mut children: BTreeMap<String, PathBuf> = BTreeMap::new();
            while let Ok(request) = requests.recv_blocking() {
                match request {
                    UiRequest::Live { terminal, reply } => {
                        let _ = reply.send(terminal == "t1" || children.contains_key(&terminal));
                    }
                    UiRequest::SpawnFolder { terminal, reply } => {
                        let folder = match terminal.as_str() {
                            "t1" => spawned.clone(),
                            child => children.get(child).cloned(),
                        };
                        let _ = reply.send(folder);
                    }
                    UiRequest::DiffShow { reply, .. } => {
                        let _ = reply.send(Err(not_available()));
                    }
                    // A run binds its child's token as the window does once the core started
                    // it (`run_with_token`), and answers that token.
                    UiRequest::Child {
                        call: Call::Run { cwd, .. },
                        family,
                        reply,
                        ..
                    } => {
                        let terminal = format!("c{}", children.len() + 1);
                        children.insert(terminal.clone(), cwd);
                        let mut tokens = window_tokens.lock().unwrap();
                        let token = tokens.issue();
                        tokens
                            .bind_in(&token, &terminal, family.as_deref())
                            .unwrap();
                        let _ = reply.send(Ok(serde_json::json!({ "token": token })));
                    }
                    UiRequest::Child { reply, .. } | UiRequest::Browser { reply, .. } => {
                        let _ = reply.send(Err(not_available()));
                    }
                }
            }
        });
        let server = serve(
            socket.clone(),
            tokens.clone(),
            Arc::new(AppHandler::new(ui, tokens.clone(), forge)),
        )
        .unwrap();
        App {
            dir,
            socket,
            tokens,
            token,
            _server: server,
        }
    }

    impl App {
        fn diff_get(&self, cwd: &Path) -> Response {
            call(
                &self.socket,
                &self.token,
                Call::DiffGet {
                    cwd: cwd.to_path_buf(),
                },
            )
        }

        fn diff_show(&self, cwd: &Path) -> Response {
            call(
                &self.socket,
                &self.token,
                Call::DiffShow {
                    cwd: cwd.to_path_buf(),
                },
            )
        }

        fn mr_open(&self, cwd: &Path) -> Response {
            self.mr_open_with(cwd, None, None, false)
        }

        fn mr_open_with(
            &self,
            cwd: &Path,
            title: Option<&str>,
            description: Option<&str>,
            draft: bool,
        ) -> Response {
            call(
                &self.socket,
                &self.token,
                Call::MrOpen {
                    cwd: cwd.to_path_buf(),
                    title: title.map(str::to_owned),
                    description: description.map(str::to_owned),
                    draft,
                },
            )
        }

        fn bound_repo(&self) -> Option<PathBuf> {
            self.repo_of(&self.token)
        }

        fn repo_of(&self, token: &str) -> Option<PathBuf> {
            self.tokens
                .lock()
                .unwrap()
                .repo_of(token)
                .map(Path::to_path_buf)
        }

        /// `t1` starts a child in `cwd`; the child's token.
        fn run_child(&self, cwd: &Path) -> String {
            self.run_child_as(&self.token, cwd)
        }

        /// The pane holding `token` starts a child in `cwd`; the child's token.
        fn run_child_as(&self, token: &str, cwd: &Path) -> String {
            let response = call(
                &self.socket,
                token,
                Call::Run {
                    cwd: cwd.to_path_buf(),
                    argv: vec!["sh".into()],
                    name: None,
                    pane: false,
                    rm: false,
                    outlive: false,
                    wait: false,
                },
            );
            assert!(response.error.is_none(), "{response:?}");
            response.result.unwrap()["token"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    }

    /// `mr.open` on `cwd` with `token`.
    fn mr_open_as(app: &App, token: &str, cwd: &Path) -> Response {
        call(
            &app.socket,
            token,
            Call::MrOpen {
                cwd: cwd.to_path_buf(),
                title: None,
                description: None,
                draft: false,
            },
        )
    }

    fn unified(response: Response) -> DiffGetResult {
        assert!(response.error.is_none(), "{response:?}");
        serde_json::from_value(response.result.unwrap()).unwrap()
    }

    fn common_dir(repo: &Path) -> PathBuf {
        repo.join(".git").canonicalize().unwrap()
    }

    #[test]
    fn diff_get_refuses_other_repository() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let result = unified(app.diff_get(&a));
        assert!(result.unified.contains("+Chambre 12"), "{}", result.unified);
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, "rooms.txt");
        assert_eq!((result.files[0].added, result.files[0].removed), (1, 0));
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        // A subfolder of the task is the task.
        std::fs::create_dir(a.join("docs")).unwrap();
        assert!(app.diff_get(&a.join("docs")).error.is_none());
    }

    #[test]
    fn diff_get_accepts_worktree() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let worktree = app.dir.path().join("hotel-vaulnaire-wt");
        git(
            &a,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "fix-rooms",
                worktree.to_str().unwrap(),
            ],
        );
        std::fs::write(worktree.join("spa.txt"), "Spa\n").unwrap();
        let result = unified(app.diff_get(&worktree));
        assert!(result.unified.contains("+Spa"), "{}", result.unified);
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
    }

    /// The command runs from a shell spawned in A, the core's foreground process (the command
    /// itself) sits in B: the binding is A's, from the spawn folder, before any request.
    #[test]
    fn outside_task_when_cli_is_foreground() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
        let reloaded = Tokens::load(app.dir.path().join(FILE));
        assert_eq!(
            reloaded.repo_of(&app.token),
            Some(common_dir(&a).as_path()),
            "the binding is saved"
        );
    }

    #[test]
    fn first_request_binds_a_home_shell() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let home = app.dir.path().join("home");
        let response = app.diff_get(&home);
        assert_eq!(code(&response), Some(ErrorCode::NotInRepo), "{response:?}");
        assert_eq!(app.bound_repo(), None, "no repository, no binding");
        assert!(app.diff_get(&a).error.is_none());
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert!(app.diff_get(&a).error.is_none());
    }

    /// The window cannot say where the terminal started: the request is refused and binds
    /// nothing, whatever folder it names.
    #[test]
    fn unknown_spawn_folder_binds_nothing() {
        let app = start(|_| None);
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        for cwd in [&b, &a] {
            let response = app.diff_get(cwd);
            assert_eq!(code(&response), Some(ErrorCode::Internal), "{response:?}");
        }
        assert_eq!(app.bound_repo(), None);
    }

    /// A stale token from an old core still names `t1`, which a new core reused for this pane,
    /// and its family is B's: the pane acts through the token it presented, A's, never through
    /// the stale one an address lookup may find first.
    #[test]
    fn a_stale_token_on_a_reused_address_is_not_the_caller() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let file = app.dir.path().join(FILE);
        // `!` sorts before any hex token: an address lookup finds the stale one first.
        let stale = serde_json::json!({
            "!stale": { "terminal": "t1", "repo": common_dir(&b) },
            app.token.clone(): "t1",
        });
        std::fs::write(&file, serde_json::to_vec(&stale).unwrap()).unwrap();
        *app.tokens.lock().unwrap() = Tokens::load(file);
        assert!(app.diff_get(&a).error.is_none());
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        let child = app.run_child(&b);
        assert_eq!(app.repo_of(&child), Some(common_dir(&a)));
    }

    /// A pane started in A renames A away, then names B: its spawn folder's repository cannot
    /// be told, so the request is refused rather than binding B. A back in place, A binds.
    #[test]
    fn a_renamed_spawn_folder_binds_nothing() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let moved = app.dir.path().join("hotel-vaulnaire-demo.bak");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        std::fs::rename(&a, &moved).unwrap();
        for response in [app.diff_get(&b), app.mr_open(&b)] {
            let error = response.error.expect("refused");
            assert_eq!(error.code, ErrorCode::Internal);
            assert!(
                error.message.contains("could not be resolved"),
                "{}",
                error.message
            );
        }
        assert_eq!(app.bound_repo(), None, "nothing bound");
        std::fs::rename(&moved, &a).unwrap();
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
    }

    #[test]
    fn diff_show_checks_the_repository() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = app.diff_show(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        let outside = app.dir.path().join("plain");
        std::fs::create_dir(&outside).unwrap();
        let response = app.diff_show(&outside);
        assert_eq!(code(&response), Some(ErrorCode::NotInRepo), "{response:?}");
        // Past the check: the pane comes with the diff view.
        let response = app.diff_show(&a);
        let error = response.error.unwrap();
        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(error.message, "not available yet");
    }

    #[test]
    fn mr_open_checks_the_repository() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = call(
            &app.socket,
            &app.token,
            Call::MrOpen {
                cwd: b,
                title: None,
                description: None,
                draft: false,
            },
        );
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
    }

    /// A pane bound to A starts a child in B: the child acts on A, as its caller does, so its
    /// first request cannot bind B.
    #[test]
    fn a_child_inherits_its_caller_repository() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        assert!(app.diff_get(&a).error.is_none());
        let child = app.run_child(&b);
        assert_eq!(app.repo_of(&child), Some(common_dir(&a)));
        let response = mr_open_as(&app, &child, &b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        let response = call(&app.socket, &child, Call::DiffGet { cwd: b });
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert_eq!(app.repo_of(&child), Some(common_dir(&a)));
    }

    /// A caller not bound yet, spawned in A: its child acts on A, and so does the caller now,
    /// as its own first request would have bound it.
    #[test]
    fn a_child_of_an_unbound_caller_gets_the_spawn_repository() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        assert_eq!(app.bound_repo(), None);
        let child = app.run_child(&b);
        assert_eq!(app.repo_of(&child), Some(common_dir(&a)));
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
        let response = mr_open_as(&app, &child, &b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
    }

    /// A caller spawned outside any repository, nothing bound: its first child's `cwd` binds
    /// the caller, as its own first request there would, and every later child shares that
    /// repository, so its children cannot reach one repository each.
    #[test]
    fn children_of_a_caller_without_repository_share_the_first_one() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let first = app.run_child(&a);
        assert_eq!(app.repo_of(&first), Some(common_dir(&a)));
        assert_eq!(
            app.bound_repo(),
            Some(common_dir(&a)),
            "the caller is bound to A"
        );
        let second = app.run_child(&b);
        assert_eq!(app.repo_of(&second), Some(common_dir(&a)));
        let response = mr_open_as(&app, &second, &b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
    }

    /// Neither the caller's spawn folder nor the run's `cwd` is in a repository: the family
    /// stays unbound, and the child's first request binds it for the caller too.
    #[test]
    fn a_child_outside_any_repository_binds_through_its_family() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let plain = app.dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let child = app.run_child(&plain);
        assert_eq!(app.repo_of(&child), None);
        assert_eq!(app.bound_repo(), None, "the caller stays unbound");
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let response = call(&app.socket, &child, Call::DiffGet { cwd: a.clone() });
        assert!(response.error.is_none(), "{response:?}");
        assert_eq!(app.bound_repo(), Some(common_dir(&a)), "the family is A's");
    }

    /// A root outside any repository starts C1 in a plain folder, then C2 in B, which binds
    /// the family to B: C1, unbound until then, cannot bind A of its own, and nor can a child of
    /// C1. A family reaches one repository.
    #[test]
    fn a_family_shares_one_repository() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let plain = app.dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let c1 = app.run_child(&plain);
        let _c2 = app.run_child(&b);
        assert_eq!(app.bound_repo(), Some(common_dir(&b)), "the family is B's");
        let response = mr_open_as(&app, &c1, &a);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        let response = call(&app.socket, &c1, Call::DiffGet { cwd: b.clone() });
        assert!(response.error.is_none(), "{response:?}");

        let grandchild = app.run_child_as(&c1, &a);
        assert_eq!(app.repo_of(&grandchild), Some(common_dir(&b)));
        let response = mr_open_as(&app, &grandchild, &a);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert_eq!(app.bound_repo(), Some(common_dir(&b)));
    }

    /// A root outside any repository whose family `c1` bound A, closes: `c1` (an `outlive`
    /// child) keeps acting on A, and only on A.
    #[test]
    fn a_family_outlives_its_root() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let child = app.run_child(&a);
        app.tokens.lock().unwrap().forget_terminal("t1");
        assert_eq!(app.repo_of(&child), Some(common_dir(&a)));
        let response = mr_open_as(&app, &child, &b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        let response = call(&app.socket, &app.token, Call::Hello);
        assert_eq!(
            code(&response),
            Some(ErrorCode::Unauthorized),
            "the root's token is no credential any more"
        );
        // A member still starts children, in the same family.
        let grandchild = app.run_child_as(&child, &b);
        assert_eq!(app.repo_of(&grandchild), Some(common_dir(&a)));
    }

    /// The root closes while its family is unbound: a member's first bind still binds the whole
    /// family, so a sibling cannot bind another repository.
    #[test]
    fn a_family_without_its_root_binds_once() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        let plain = app.dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let c1 = app.run_child(&plain);
        let c2 = app.run_child(&plain);
        app.tokens.lock().unwrap().forget_terminal("t1");
        let response = call(&app.socket, &c1, Call::DiffGet { cwd: a.clone() });
        assert!(response.error.is_none(), "{response:?}");
        assert_eq!(app.repo_of(&c2), Some(common_dir(&a)));
        let response = call(&app.socket, &c2, Call::DiffGet { cwd: b });
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
    }

    /// An unbound caller removed the folder it started in: git cannot say its repository, so
    /// the run is refused rather than read as "no repository", which would let the run's `cwd`
    /// choose it.
    #[test]
    fn a_run_of_a_caller_whose_folder_went_is_refused() {
        let app = start(|dir| {
            let home = dir.join("home");
            std::fs::create_dir(&home).unwrap();
            Some(home)
        });
        std::fs::remove_dir(app.dir.path().join("home")).unwrap();
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = call(
            &app.socket,
            &app.token,
            Call::Run {
                cwd: b,
                argv: vec!["sh".into()],
                name: None,
                pane: false,
                rm: false,
                outlive: false,
                wait: false,
            },
        );
        let error = response.error.expect("refused");
        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(app.bound_repo(), None, "the caller stays unbound");
        let tokens = app.tokens.lock().unwrap();
        assert_eq!(tokens.token_of_terminal(CHILD), None, "no child token");
    }

    /// The window cannot say where an unbound caller started: its repository is unknown, so
    /// the run is refused rather than letting the child bind the repository of its `cwd`.
    #[test]
    fn a_run_of_a_caller_with_unknown_folder_is_refused() {
        let app = start(|_| None);
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = call(
            &app.socket,
            &app.token,
            Call::Run {
                cwd: b,
                argv: vec!["sh".into()],
                name: None,
                pane: false,
                rm: false,
                outlive: false,
                wait: false,
            },
        );
        let error = response.error.expect("refused");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(
            error.message.contains("repository could not be resolved"),
            "{}",
            error.message
        );
        assert_eq!(app.bound_repo(), None, "the caller stays unbound");
        let tokens = app.tokens.lock().unwrap();
        assert_eq!(tokens.token_of_terminal(CHILD), None, "no child token");
    }

    #[test]
    fn relative_folder_is_refused() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let response = app.diff_get(Path::new("hotel-vaulnaire-demo"));
        assert_eq!(code(&response), Some(ErrorCode::BadRequest), "{response:?}");
        assert_eq!(app.bound_repo(), None);
    }

    #[test]
    fn detached_head_is_refused() {
        let app = start(|dir| Some(repo(dir, "hotel-vaulnaire-demo")));
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        git(&a, &["checkout", "-q", "--detach"]);
        let response = app.diff_get(&a);
        assert_eq!(
            code(&response),
            Some(ErrorCode::DetachedHead),
            "{response:?}"
        );
    }

    /// A shell started on a detached HEAD in A still binds A from its spawn folder: a first
    /// request naming B is refused, while A's own requests keep refusing the detached HEAD.
    #[test]
    fn detached_spawn_folder_binds_its_repository() {
        let app = start(|dir| {
            let a = repo(dir, "hotel-vaulnaire-demo");
            git(&a, &["checkout", "-q", "--detach"]);
            Some(a)
        });
        let a = app.dir.path().join("hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        let response = app.diff_get(&b);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
        assert_eq!(app.bound_repo(), Some(common_dir(&a)));
        let response = app.mr_open(&a);
        assert_eq!(
            code(&response),
            Some(ErrorCode::DetachedHead),
            "{response:?}"
        );
    }

    // `mr.open` against a bare `origin` and a GitLab stub on 127.0.0.1; tokens in memory.

    const HOST: &str = "gitlab.example.invalid";
    const PROJECT: &str = "hotel-vaulnaire/demo";
    const GITLAB_TOKEN: &str = "glpat-vaulnaire-test";

    /// A clone of a bare `origin`, `main` pushed, then a branch `fix-rooms` with one commit and
    /// a clean tree. `origin` fetches from `https://HOST/PROJECT.git` and pushes to
    /// `ssh://git@HOST/PROJECT.git`, the same project; a fake `ssh` (`core.sshCommand`) serves
    /// that push from the bare folder.
    fn mr_repo(parent: &Path) -> PathBuf {
        let bare = parent.join("origin.git");
        git(
            parent,
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        let ssh = parent.join("fake-ssh");
        std::fs::write(
            &ssh,
            format!(
                "#!/bin/sh\nfor last; do :; done\ncase \"$last\" in\n  git-receive-pack*) exec git receive-pack '{0}' ;;\n  git-upload-pack*) exec git upload-pack '{0}' ;;\nesac\nexit 1\n",
                bare.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = parent.join("hotel-vaulnaire-demo");
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        git(&path, &["config", "core.sshCommand", ssh.to_str().unwrap()]);
        git(&path, &["config", "ssh.variant", "simple"]);
        std::fs::write(path.join("rooms.txt"), "Chambre 11\n").unwrap();
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "list the rooms"]);
        let url = format!("https://{HOST}/{PROJECT}.git");
        git(&path, &["remote", "add", "origin", &url]);
        let push_url = format!("ssh://git@{HOST}/{PROJECT}.git");
        git(&path, &["config", "remote.origin.pushurl", &push_url]);
        git(&path, &["push", "-q", "-u", "origin", "main"]);
        git(
            &path,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git(&path, &["checkout", "-q", "-b", "fix-rooms"]);
        std::fs::write(path.join("rooms.txt"), "Chambre 11\nChambre 12\n").unwrap();
        git(&path, &["commit", "-q", "-am", "add room 12"]);
        path
    }

    /// Every ref of `dir` and where it points.
    fn refs(dir: &Path) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn rev(dir: &Path, rev: &str) -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "-q", "--verify", rev])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    /// HEAD, the index and the work tree's status: what `mr.open` must never change.
    fn snapshot(dir: &Path) -> (Option<String>, String, String) {
        let read = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        (
            rev(dir, "HEAD"),
            read(&["ls-files", "--stage"]),
            read(&["status", "--porcelain", "--untracked-files=all"]),
        )
    }

    /// GitLab's API, as far as `mr.open` calls it: the project (its default branch), the open
    /// merge requests by source branch, a creation. Refuses any other token.
    #[derive(Clone, Default)]
    struct StubGitLab {
        base: String,
        /// The body of each creation, in order.
        created: Arc<Mutex<Vec<serde_json::Value>>>,
        /// The project's default branch, `main` unless a test says otherwise.
        default_branch: Arc<Mutex<String>>,
        /// Every request's first line, in order.
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl StubGitLab {
        fn start() -> StubGitLab {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let stub = StubGitLab {
                base: format!("http://{}/api/v4", listener.local_addr().unwrap()),
                created: Arc::default(),
                default_branch: Arc::new(Mutex::new("main".into())),
                requests: Arc::default(),
            };
            let created = stub.created.clone();
            let default_branch = stub.default_branch.clone();
            let requests = stub.requests.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let (head, body) = read_http(&mut stream);
                    let first = head.lines().next().unwrap_or_default().to_owned();
                    requests.lock().unwrap().push(first);
                    let default = default_branch.lock().unwrap().clone();
                    let (status, reply) = answer_gitlab(&head, &body, &created, &default);
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
                }
            });
            stub
        }

        fn forge(&self, token: Option<&str>) -> ForgeAccess {
            let store = Arc::new(MemoryStore::new());
            if let Some(token) = token {
                store.set(HOST, token).unwrap();
            }
            let base = self.base.clone();
            ForgeAccess {
                store,
                connect: Arc::new(move |host, token| {
                    assert_eq!(host, HOST, "the host comes from origin");
                    sh1ft_forge::GitLab::with_base(&base, token)
                }),
            }
        }

        fn created(&self) -> Vec<serde_json::Value> {
            self.created.lock().unwrap().clone()
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    fn mr_url(n: usize) -> String {
        format!("https://{HOST}/{PROJECT}/-/merge_requests/{n}")
    }

    fn answer_gitlab(
        head: &str,
        body: &str,
        created: &Mutex<Vec<serde_json::Value>>,
        default_branch: &str,
    ) -> (&'static str, String) {
        let authorized = head
            .lines()
            .any(|l| l.eq_ignore_ascii_case(&format!("authorization: Bearer {GITLAB_TOKEN}")));
        if !authorized {
            return (
                "401 Unauthorized",
                r#"{"message":"401 Unauthorized"}"#.into(),
            );
        }
        let mut created = created.lock().unwrap();
        if head.starts_with("POST ") {
            created.push(serde_json::from_str(body).unwrap());
            let n = created.len();
            let mr = serde_json::json!({
                "web_url": mr_url(n), "source_project_id": 1, "target_project_id": 1,
            });
            return ("201 Created", mr.to_string());
        }
        // `GET <path>[?<query>] HTTP/1.1`
        let target = head
            .lines()
            .next()
            .and_then(|l| l.split(' ').nth(1))
            .unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if !path.ends_with("/merge_requests") {
            let project = serde_json::json!({ "id": 1, "default_branch": default_branch });
            return ("200 OK", project.to_string());
        }
        // Each parameter on its own, in any order, percent-decoded as GitLab reads it.
        let param = |name: &str| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .map(|value| {
                    percent_encoding::percent_decode_str(value)
                        .decode_utf8_lossy()
                        .into_owned()
                })
        };
        let source = param("source_branch");
        let opened = param("state").as_deref() == Some("opened");
        let open: Vec<serde_json::Value> = created
            .iter()
            .enumerate()
            .filter(|(_, mr)| opened && source.as_deref() == mr["source_branch"].as_str())
            .map(|(i, _)| {
                serde_json::json!({
                    "web_url": mr_url(i + 1), "source_project_id": 1, "target_project_id": 1,
                })
            })
            .collect();
        ("200 OK", serde_json::Value::from(open).to_string())
    }

    fn read_http(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = std::io::Read::read(stream, &mut buf).unwrap_or(0);
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if data.len() >= end + 4 + length {
                    return (text[..end].to_owned(), text[end + 4..].to_owned());
                }
            }
            if n == 0 {
                return (text, String::new());
            }
        }
    }

    fn opened(response: Response) -> MrOpenResult {
        assert!(response.error.is_none(), "{response:?}");
        serde_json::from_value(response.result.unwrap()).unwrap()
    }

    #[test]
    fn mr_open_refuses_default_branch() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        git(&repo, &["checkout", "-q", "main"]);
        let response = app.mr_open(&repo);
        assert_eq!(
            code(&response),
            Some(ErrorCode::DefaultBranch),
            "{response:?}"
        );
        assert!(stub.created().is_empty());
    }

    #[test]
    fn mr_open_refuses_dirty_tree() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        std::fs::write(repo.join("spa.txt"), "Spa\n").unwrap();
        let response = app.mr_open(&repo);
        assert_eq!(
            code(&response),
            Some(ErrorCode::UncommittedChanges),
            "{response:?}"
        );
        let bare = app.dir.path().join("origin.git");
        assert_eq!(rev(&bare, "refs/heads/fix-rooms"), None, "nothing pushed");
        assert!(stub.created().is_empty());
    }

    #[test]
    fn mr_open_refuses_no_token() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(None));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        let response = app.mr_open(&repo);
        let error = response.error.clone().unwrap();
        assert_eq!(error.code, ErrorCode::NoForgeToken, "{response:?}");
        assert!(error.message.contains(HOST), "{}", error.message);
        assert!(error.message.contains("Settings"), "{}", error.message);
        assert!(!error.message.contains("glab"), "{}", error.message);
        let bare = app.dir.path().join("origin.git");
        assert_eq!(rev(&bare, "refs/heads/fix-rooms"), None, "nothing pushed");
    }

    #[test]
    fn mr_open_pushes_and_creates() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        let result = opened(app.mr_open(&repo));
        assert_eq!(result.url, mr_url(1));
        assert!(result.created);
        assert_eq!(result.project, format!("{HOST}/{PROJECT}"));
        let bare = app.dir.path().join("origin.git");
        assert_eq!(rev(&bare, "refs/heads/fix-rooms"), rev(&repo, "HEAD"));
        let created = stub.created();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0]["source_branch"], "fix-rooms");
        assert_eq!(created[0]["target_branch"], "main");
        assert_eq!(
            created[0]["title"], "add room 12",
            "the only commit's subject"
        );
        assert_eq!(created[0]["description"], "- add room 12");
    }

    /// A branch with a `/`: GitLab is sent it percent-encoded, and the open merge request is
    /// found again by its real name.
    #[test]
    fn mr_open_finds_a_branch_with_a_slash() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        git(&repo, &["branch", "-q", "-m", "fix/spa-rooms"]);
        let first = opened(app.mr_open(&repo));
        assert!(first.created);
        assert_eq!(stub.created()[0]["source_branch"], "fix/spa-rooms");
        let second = opened(app.mr_open(&repo));
        assert_eq!(second.url, first.url);
        assert!(!second.created);
        assert_eq!(stub.created().len(), 1);
        let bare = app.dir.path().join("origin.git");
        assert_eq!(rev(&bare, "refs/heads/fix/spa-rooms"), rev(&repo, "HEAD"));
    }

    #[test]
    fn mr_open_twice_returns_same_url() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        // Counts the pushes.
        let pushes = app.dir.path().join("pushes.log");
        let hook = repo.join(".git/hooks/pre-push");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\necho push >> '{}'\n", pushes.display()),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let count = || {
            std::fs::read_to_string(&pushes)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let first = opened(app.mr_open(&repo));
        assert!(first.created);
        assert_eq!(count(), 1);
        let second = opened(app.mr_open(&repo));
        assert_eq!(second.url, first.url);
        assert!(!second.created);
        assert_eq!(count(), 1, "up to date: no second push");
        // A new commit: pushed, the same merge request.
        std::fs::write(repo.join("spa.txt"), "Spa\n").unwrap();
        git(&repo, &["add", "spa.txt"]);
        git(&repo, &["commit", "-q", "-m", "add the spa"]);
        let third = opened(app.mr_open(&repo));
        assert_eq!(third.url, first.url);
        assert!(!third.created);
        assert_eq!(count(), 2);
        let bare = app.dir.path().join("origin.git");
        assert_eq!(rev(&bare, "refs/heads/fix-rooms"), rev(&repo, "HEAD"));
        assert_eq!(stub.created().len(), 1);
    }

    #[test]
    fn mr_open_never_commits() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        // Refused with changes: none committed, none staged.
        std::fs::write(
            repo.join("rooms.txt"),
            "Chambre 11\nChambre 12\nChambre 13\n",
        )
        .unwrap();
        std::fs::write(repo.join("spa.txt"), "Spa\n").unwrap();
        let before = snapshot(&repo);
        let response = app.mr_open(&repo);
        assert_eq!(code(&response), Some(ErrorCode::UncommittedChanges));
        assert_eq!(snapshot(&repo), before);
        // Clean: opened, HEAD and the index as they were.
        git(&repo, &["checkout", "-q", "--", "rooms.txt"]);
        std::fs::remove_file(repo.join("spa.txt")).unwrap();
        let before = snapshot(&repo);
        opened(app.mr_open(&repo));
        assert_eq!(snapshot(&repo), before);
    }

    /// `origin/HEAD` names another branch and the agent sits on `main`: still refused, nothing
    /// pushed, the bare `origin` unchanged. GitLab's default is another branch here, so only the
    /// `main`/`master` guard stands.
    #[test]
    fn mr_open_refuses_spoofed_origin_head() {
        let stub = StubGitLab::start();
        *stub.default_branch.lock().unwrap() = "develop".into();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        git(&repo, &["update-ref", "refs/remotes/origin/foo", "HEAD"]);
        git(
            &repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/foo",
            ],
        );
        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("spa.txt"), "Spa\n").unwrap();
        git(&repo, &["add", "spa.txt"]);
        git(&repo, &["commit", "-q", "-m", "add the spa"]);
        let bare = app.dir.path().join("origin.git");
        let before = refs(&bare);
        let response = app.mr_open(&repo);
        assert_eq!(
            code(&response),
            Some(ErrorCode::DefaultBranch),
            "{response:?}"
        );
        assert_eq!(refs(&bare), before, "nothing pushed");
        assert_eq!(
            stub.requests(),
            Vec::<String>::new(),
            "refused before GitLab"
        );
    }

    /// GitLab names the task's branch as the project's default: refused before any push.
    #[test]
    fn mr_open_refuses_remote_default_branch() {
        let stub = StubGitLab::start();
        *stub.default_branch.lock().unwrap() = "fix-rooms".into();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        let bare = app.dir.path().join("origin.git");
        let before = refs(&bare);
        let response = app.mr_open(&repo);
        assert_eq!(
            code(&response),
            Some(ErrorCode::DefaultBranch),
            "{response:?}"
        );
        assert_eq!(refs(&bare), before, "nothing pushed");
        let requests = stub.requests();
        assert_eq!(requests.len(), 1, "only the project read: {requests:?}");
        assert!(requests[0].starts_with("GET /api/v4/projects/hotel-vaulnaire%2Fdemo "));
    }

    /// The merge request targets the default branch GitLab names, not the local one.
    #[test]
    fn mr_open_targets_gitlab_default_branch() {
        let stub = StubGitLab::start();
        *stub.default_branch.lock().unwrap() = "trunk".into();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        opened(app.mr_open(&repo));
        assert_eq!(stub.created()[0]["target_branch"], "trunk");
    }

    /// `origin` pushes to another project than it fetches from: refused, both named.
    #[test]
    fn mr_open_refuses_another_push_project() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        let other = format!("ssh://git@{HOST}/auberge-de-marnegrise/demo.git");
        git(&repo, &["config", "remote.origin.pushurl", &other]);
        let bare = app.dir.path().join("origin.git");
        let before = refs(&bare);
        let response = app.mr_open(&repo);
        let error = response.error.clone().unwrap();
        assert_eq!(error.code, ErrorCode::NoOrigin, "{response:?}");
        assert!(
            error.message.contains(&format!("{HOST}/{PROJECT}")),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains(&format!("{HOST}/auberge-de-marnegrise/demo")),
            "{}",
            error.message
        );
        assert_eq!(refs(&bare), before);
        assert!(stub.created().is_empty());
    }

    /// Two `pushurl` entries, the first the right project, the second another: `git push`
    /// would send to both, so refused, both projects named.
    #[test]
    fn mr_open_checks_every_push_url() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        let other = format!("ssh://git@{HOST}/auberge-de-marnegrise/demo.git");
        git(&repo, &["config", "--add", "remote.origin.pushurl", &other]);
        let bare = app.dir.path().join("origin.git");
        let before = refs(&bare);
        let response = app.mr_open(&repo);
        let error = response.error.clone().unwrap();
        assert_eq!(error.code, ErrorCode::NoOrigin, "{response:?}");
        assert!(
            error.message.contains(&format!("{HOST}/{PROJECT}"))
                && error
                    .message
                    .contains(&format!("{HOST}/auberge-de-marnegrise/demo")),
            "{}",
            error.message
        );
        assert_eq!(refs(&bare), before);
        assert!(stub.created().is_empty());
    }

    /// `--title`, `--description` and `--draft` reach GitLab as sent; a blank description is
    /// none.
    #[test]
    fn mr_open_flags_reach_gitlab() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        opened(app.mr_open_with(&repo, Some("Rooms of the spa"), Some("Adds room 12."), true));
        let created = stub.created();
        assert_eq!(created[0]["title"], "Draft: Rooms of the spa");
        assert_eq!(created[0]["description"], "Adds room 12.");

        git(&repo, &["checkout", "-q", "-b", "fix-spa"]);
        std::fs::write(repo.join("spa.txt"), "Spa\n").unwrap();
        git(&repo, &["add", "spa.txt"]);
        git(&repo, &["commit", "-q", "-m", "add the spa"]);
        opened(app.mr_open_with(&repo, Some("  "), Some(" \n "), false));
        let created = stub.created();
        assert_eq!(
            created[1]["title"], "fix-spa",
            "two commits: the branch's name"
        );
        assert_eq!(created[1]["description"], "- add room 12\n- add the spa");
    }

    /// While a merge request is at work for the task, a second is refused `busy`; once it ends,
    /// the next goes through.
    #[test]
    fn mr_open_one_at_a_time_per_task() {
        let stub = StubGitLab::start();
        let app = start_with_forge(|dir| Some(mr_repo(dir)), stub.forge(Some(GITLAB_TOKEN)));
        let repo = app.dir.path().join("hotel-vaulnaire-demo");
        // The push waits for `go`, after saying it started.
        let started = app.dir.path().join("started");
        let go = app.dir.path().join("go");
        let hook = repo.join(".git/hooks/pre-push");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\ntouch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
                started.display(),
                go.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let first = std::thread::scope(|scope| {
            let first = scope.spawn(|| app.mr_open(&repo));
            let since = std::time::Instant::now();
            while !started.exists() {
                assert!(since.elapsed() < std::time::Duration::from_secs(20));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let second = app.mr_open(&repo);
            assert_eq!(code(&second), Some(ErrorCode::Busy), "{second:?}");
            std::fs::write(&go, "").unwrap();
            first.join().unwrap()
        });
        let first = opened(first);
        assert!(first.created);
        let again = opened(app.mr_open(&repo));
        assert_eq!(again.url, first.url);
    }
}
