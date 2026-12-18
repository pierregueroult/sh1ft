//! The local API's socket: one JSON request line per connection, answered with one JSON line.
//!
//! Each request is checked in this order, and the first rule broken answers: the line fits
//! ([`Limits::max_line`]), the `version` is this one (`VersionMismatch`), the request parses
//! (`BadRequest`), the token is bound to a terminal (`Unauthorized`), that terminal still runs
//! (`Unauthorized`). Only then does the [`Handler`] see it, as [`Caller::Terminal`].

use std::fs::Permissions;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use serde_json::Value;
use sh1ft_api::{Call, ErrorCode, PROTOCOL_VERSION, Request, Response};
use smol::Async;
use smol::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use smol::lock::Semaphore;

use super::tokens::Tokens;

/// Who a request acts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// The owner's own gestures in the UI. Built only in-process: the server never makes one,
    /// whatever a request carries.
    Owner,
    /// The pane whose token the request carried.
    Terminal(Pane),
}

/// A pane's terminal, and the token its request carried: the token, not the address (which a
/// new core may give again), says which family the request acts for.
#[derive(Clone, PartialEq, Eq)]
pub struct Pane {
    pub terminal: String,
    pub token: String,
}

impl Pane {
    pub fn new(terminal: impl Into<String>, token: impl Into<String>) -> Pane {
        Pane {
            terminal: terminal.into(),
            token: token.into(),
        }
    }
}

/// The token stands for a pane: only its terminal shows in a log or a panic message.
impl std::fmt::Debug for Pane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pane")
            .field("terminal", &self.terminal)
            .finish_non_exhaustive()
    }
}

/// What answers the requests that passed the server's checks.
pub trait Handler: Send + Sync {
    fn handle(&self, caller: Caller, call: Call) -> BoxFuture<'static, Response>;

    /// Whether the core still runs `terminal`: a token outliving its terminal (the pane went
    /// before its token was dropped, a new core reusing the address) acts for nothing.
    fn is_live(&self, terminal: &str) -> BoxFuture<'static, bool>;

    /// Work the handler still runs past its answer (a push on a blocking thread): the quit
    /// waits for it as for the requests in flight.
    fn busy(&self) -> usize {
        0
    }
}

/// The bounds a connection lives within.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The longest request line, its newline included.
    pub max_line: usize,
    /// The time a client has to send its line once connected.
    pub read_deadline: Duration,
    /// The time a client has to take the answer.
    pub write_deadline: Duration,
    /// Connections served at once; past it, the next is accepted once one ends (it waits in
    /// the socket's backlog meanwhile).
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_line: 64 * 1024,
            read_deadline: Duration::from_secs(10),
            write_deadline: Duration::from_secs(10),
            max_connections: 64,
        }
    }
}

/// The server running; dropping it stops accepting connections (those open finish).
pub struct ServerHandle {
    in_flight: Arc<AtomicUsize>,
    handler: Arc<dyn Handler>,
    _accept: smol::Task<()>,
}

impl ServerHandle {
    /// Requests read and not yet answered, and the handler's work past its answer (the
    /// owner's own merge requests included): the quit waits for them.
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst) + self.handler.busy()
    }

    /// Returns once no request is in flight, or `deadline` passed.
    pub async fn settled(&self, deadline: Duration) {
        let start = Instant::now();
        while self.in_flight() > 0 && start.elapsed() < deadline {
            smol::Timer::after(SETTLE_POLL).await;
        }
    }
}

/// How often [`ServerHandle::settled`] looks.
const SETTLE_POLL: Duration = Duration::from_millis(20);

/// [`serve_with`] the default [`Limits`].
pub fn serve(
    socket: PathBuf,
    tokens: Arc<Mutex<Tokens>>,
    handler: Arc<dyn Handler>,
) -> io::Result<ServerHandle> {
    serve_with(socket, tokens, handler, Limits::default())
}

/// Binds `socket` (0600, replacing a stale socket, refusing a link or any other file, or a
/// socket another process still serves) and accepts on it, one smol task per connection.
pub fn serve_with(
    socket: PathBuf,
    tokens: Arc<Mutex<Tokens>>,
    handler: Arc<dyn Handler>,
    limits: Limits,
) -> io::Result<ServerHandle> {
    let listener = Async::new(bind(&socket)?)?;
    let in_flight = Arc::new(AtomicUsize::new(0));
    let shared = Arc::new(Shared {
        tokens,
        handler: handler.clone(),
        limits,
        in_flight: in_flight.clone(),
    });
    let slots = Arc::new(Semaphore::new(limits.max_connections.max(1)));
    let accept = smol::spawn(async move {
        loop {
            let slot = slots.acquire_arc().await;
            match listener.accept().await {
                Ok((stream, _)) => {
                    let shared = shared.clone();
                    smol::spawn(async move {
                        serve_one(stream, shared).await;
                        drop(slot);
                    })
                    .detach();
                }
                // Out of descriptors, most likely: give the open connections time to end.
                Err(_) => {
                    smol::Timer::after(Duration::from_millis(100)).await;
                }
            }
        }
    });
    Ok(ServerHandle {
        in_flight,
        handler,
        _accept: accept,
    })
}

/// Makes the listening socket aside, sets it 0600, then renames it over `socket`: the path
/// never holds a socket others may open, and a link put there is replaced, never followed.
fn bind(socket: &Path) -> io::Result<UnixListener> {
    check_place(socket)?;
    let name = socket
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the socket has no name"))?;
    let tmp = socket.with_file_name(format!(".{}.tmp", name.to_string_lossy()));
    // Left by a run that died between the bind and the rename.
    let _ = std::fs::remove_file(&tmp);
    let listener = UnixListener::bind(&tmp)?;
    let placed = std::fs::set_permissions(&tmp, Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&tmp, socket));
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(listener)
}

/// Whether `socket` may take the new socket: free, or a socket nobody serves any more.
fn check_place(socket: &Path) -> io::Result<()> {
    let meta = match std::fs::symlink_metadata(socket) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(meta) => meta,
    };
    let kind = meta.file_type();
    if kind.is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a symbolic link: not replaced", socket.display()),
        ));
    }
    if !kind.is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is not a socket: not replaced", socket.display()),
        ));
    }
    if UnixStream::connect(socket).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("another process serves {}", socket.display()),
        ));
    }
    Ok(())
}

struct Shared {
    tokens: Arc<Mutex<Tokens>>,
    handler: Arc<dyn Handler>,
    limits: Limits,
    in_flight: Arc<AtomicUsize>,
}

/// Counts a piece of work (a request from its reading to its answer) however it ends.
pub struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    pub fn start(count: &Arc<AtomicUsize>) -> InFlight {
        count.fetch_add(1, Ordering::SeqCst);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

enum Line {
    Read(Vec<u8>),
    TooLong,
    /// Nothing before the end, the deadline or an error: nobody to answer.
    Nothing,
}

/// Reads one line, answers it, and closes.
async fn serve_one(stream: Async<UnixStream>, shared: Arc<Shared>) {
    let limits = shared.limits;
    let line = within(limits.read_deadline, read_line(&stream, limits.max_line))
        .await
        .unwrap_or(Line::Nothing);
    if matches!(line, Line::Nothing) {
        return;
    }
    let _busy = InFlight::start(&shared.in_flight);
    let response = match line {
        Line::Nothing => return,
        Line::TooLong => Response::failure(
            ErrorCode::BadRequest,
            format!("the request is over {} bytes", limits.max_line),
        ),
        Line::Read(bytes) => answer(&bytes, &shared).await,
    };
    let Ok(mut out) = serde_json::to_vec(&response) else {
        return;
    };
    out.push(b'\n');
    let _ = within(limits.write_deadline, async {
        (&stream).write_all(&out).await?;
        (&stream).flush().await
    })
    .await;
}

/// `work`'s output, or None once `deadline` passed.
async fn within<T>(deadline: Duration, work: impl Future<Output = T>) -> Option<T> {
    smol::future::or(async { Some(work.await) }, async {
        smol::Timer::after(deadline).await;
        None
    })
    .await
}

async fn read_line(stream: &Async<UnixStream>, max_line: usize) -> Line {
    let limit = u64::try_from(max_line)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut reader = BufReader::new(stream.take(limit));
    let mut bytes = Vec::new();
    match reader.read_until(b'\n', &mut bytes).await {
        Err(_) => Line::Nothing,
        Ok(_) if bytes.len() > max_line => Line::TooLong,
        Ok(_) if bytes.is_empty() => Line::Nothing,
        Ok(_) => Line::Read(bytes),
    }
}

/// The checks of the module's header, then the handler.
async fn answer(bytes: &[u8], shared: &Shared) -> Response {
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(error) => {
            return Response::failure(
                ErrorCode::BadRequest,
                format!("the request is not JSON: {error}"),
            );
        }
    };
    // Checked before the shape: another version may shape its calls differently.
    match value.get("version").and_then(Value::as_u64) {
        Some(version) if version == u64::from(PROTOCOL_VERSION) => {}
        Some(version) => {
            return Response::failure(
                ErrorCode::VersionMismatch,
                format!("protocol version {version} asked, this sh1ft speaks {PROTOCOL_VERSION}"),
            );
        }
        None => {
            return Response::failure(ErrorCode::BadRequest, "the request has no version");
        }
    }
    let request: Request = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(error) => {
            return Response::failure(
                ErrorCode::BadRequest,
                format!("not a sh1ft request: {error}"),
            );
        }
    };
    let terminal = shared
        .tokens
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .terminal_of(&request.token)
        .map(str::to_owned);
    let Some(terminal) = terminal else {
        return Response::failure(
            ErrorCode::Unauthorized,
            "the token is not a sh1ft pane's: run the command inside a sh1ft pane",
        );
    };
    if !shared.handler.is_live(&terminal).await {
        return Response::failure(
            ErrorCode::Unauthorized,
            "the token's terminal no longer runs",
        );
    }
    shared
        .handler
        .handle(
            Caller::Terminal(Pane::new(terminal, request.token)),
            request.call,
        )
        .await
}
