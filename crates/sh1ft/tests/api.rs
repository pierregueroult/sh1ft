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
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, Mutex, Once};

    use sh1ft::api::handlers::{AppHandler, UI_QUEUE, UiRequest, not_available};
    use sh1ft::api::server::{ServerHandle, serve};
    use sh1ft::api::tokens::{FILE, Tokens};
    use sh1ft_api::{Call, DiffGetResult, ErrorCode, Response};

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

    /// The app's handler on a socket, with a window that says `t1` runs, spawned in `spawn`.
    fn start(spawn: impl Fn(&Path) -> Option<PathBuf>) -> App {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("api.sock");
        let mut tokens = Tokens::load(dir.path().join(FILE));
        let token = tokens.issue();
        tokens.bind(&token, "t1").unwrap();
        let tokens = Arc::new(Mutex::new(tokens));
        let (ui, requests) = smol::channel::bounded(UI_QUEUE);
        let spawned = spawn(dir.path());
        std::thread::spawn(move || {
            while let Ok(request) = requests.recv_blocking() {
                match request {
                    UiRequest::Live { terminal, reply } => {
                        let _ = reply.send(terminal == "t1");
                    }
                    UiRequest::SpawnFolder { terminal, reply } => {
                        let _ = reply.send(spawned.clone().filter(|_| terminal == "t1"));
                    }
                    UiRequest::DiffShow { reply, .. } => {
                        let _ = reply.send(Err(not_available()));
                    }
                    UiRequest::MrOpen { reply, .. } => {
                        let _ = reply.send(Err(not_available()));
                    }
                }
            }
        });
        let server = serve(
            socket.clone(),
            tokens.clone(),
            Arc::new(AppHandler::new(ui, tokens.clone())),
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

        fn bound_repo(&self) -> Option<PathBuf> {
            self.tokens
                .lock()
                .unwrap()
                .repo_of(&self.token)
                .map(Path::to_path_buf)
        }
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

    /// The window cannot say where the terminal started: the first request binds.
    #[test]
    fn unknown_spawn_folder_binds_the_first_request() {
        let app = start(|_| None);
        let a = repo(app.dir.path(), "hotel-vaulnaire-demo");
        let b = repo(app.dir.path(), "auberge-marnegrise-demo");
        assert!(app.diff_get(&b).error.is_none());
        let response = app.diff_get(&a);
        assert_eq!(
            code(&response),
            Some(ErrorCode::OutsideTask),
            "{response:?}"
        );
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
}
