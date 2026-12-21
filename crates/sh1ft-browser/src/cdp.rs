//! CDP over Chromium's pipe: fd 3 carries our commands, fd 4 carries replies and events,
//! one JSON message per NUL byte.

use crate::{BrowserError, launch};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smol::channel::{Receiver, Sender, TrySendError};
use smol::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use smol::{Async, Task};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Page noise waiting to be read; beyond it, noise is dropped and counted.
const NOISE_CAPACITY: usize = 1024;

/// One CDP event; `session` is the flat session id, `None` for the browser itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

type Reply = Result<Value, BrowserError>;

/// What the caller side and the reader share.
struct Shared {
    next_id: AtomicU64,
    /// Calls waiting for their reply by `id`; `None` once fd 4 has closed.
    pending: Mutex<Option<HashMap<u64, Sender<Reply>>>>,
    dropped: AtomicU64,
}

impl Shared {
    fn pending(&self) -> MutexGuard<'_, Option<HashMap<u64, Sender<Reply>>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

/// A CDP connection: one writer task, one reader task.
pub struct Cdp {
    shared: Arc<Shared>,
    commands: Sender<Vec<u8>>,
    events: Receiver<Event>,
    noise: Receiver<Event>,
    frames: Receiver<Event>,
    _reader: Task<()>,
    _writer: Task<()>,
}

impl Cdp {
    /// Starts Chromium on the pipe; the child is killed when dropped.
    pub fn launch(exe: &Path, profile: &Path) -> Result<(Cdp, smol::process::Child), BrowserError> {
        let (child, reader, writer) = launch::spawn(exe, profile)?;
        let io = |e: std::io::Error| BrowserError::Launch(e.to_string());
        let cdp = Cdp::over(
            Async::new(reader).map_err(io)?,
            Async::new(writer).map_err(io)?,
        );
        Ok((cdp, child))
    }

    fn over<R, W>(reader: R, writer: W) -> Cdp
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let shared = Arc::new(Shared {
            next_id: AtomicU64::new(1),
            pending: Mutex::new(Some(HashMap::new())),
            dropped: AtomicU64::new(0),
        });
        let (commands, queue) = smol::channel::unbounded();
        let (events_tx, events) = smol::channel::unbounded();
        let (noise_tx, noise) = smol::channel::bounded(NOISE_CAPACITY);
        let (frame_tx, frames) = smol::channel::bounded(1);
        let router = Router {
            shared: shared.clone(),
            commands: commands.clone(),
            events: events_tx,
            noise: noise_tx,
            frame_tx,
            frame_rx: frames.clone(),
        };
        Cdp {
            shared,
            commands,
            events,
            noise,
            frames,
            _reader: smol::spawn(read_loop(reader, router)),
            _writer: smol::spawn(write_loop(writer, queue)),
        }
    }

    /// Sends a command; the future ends with its `result`, or why there is none.
    /// The command is queued at once; dropping the future forgets the reply.
    pub fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, BrowserError>> + Send + use<> {
        let id = self.shared.next_id();
        let waiting = self.send(id, session, method, &params);
        let forget = Forget {
            shared: self.shared.clone(),
            id,
        };
        async move {
            let _forget = forget;
            waiting?.recv().await.unwrap_or(Err(BrowserError::Closed))
        }
    }

    fn send(
        &self,
        id: u64,
        session: Option<&str>,
        method: &str,
        params: &Value,
    ) -> Result<Receiver<Reply>, BrowserError> {
        let bytes = encode(id, session, method, params)?;
        let (tx, rx) = smol::channel::bounded(1);
        // Registered before it is queued, so the reply always finds its caller.
        self.shared
            .pending()
            .as_mut()
            .ok_or(BrowserError::Closed)?
            .insert(id, tx);
        self.commands
            .try_send(bytes)
            .map_err(|_| BrowserError::Closed)?;
        Ok(rx)
    }

    /// Lifecycle events and every event without a route of its own. Unbounded.
    pub fn events(&self) -> Receiver<Event> {
        self.events.clone()
    }

    /// Page noise (`Runtime.*`, `Log.*`, `Network.*`), at most 1024 waiting.
    pub fn noise(&self) -> Receiver<Event> {
        self.noise.clone()
    }

    /// Noise events dropped because nobody read them in time.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// The newest `Page.screencastFrame` not yet taken (a slot of one).
    pub fn frames(&self) -> Receiver<Event> {
        self.frames.clone()
    }
}

/// Removes a call from the pending map when its future ends or is dropped.
struct Forget {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for Forget {
    fn drop(&mut self) {
        if let Some(pending) = self.shared.pending().as_mut() {
            pending.remove(&self.id);
        }
    }
}

#[derive(Serialize)]
struct Outgoing<'a> {
    id: u64,
    method: &'a str,
    params: &'a Value,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    session: Option<&'a str>,
}

/// One command as written on fd 3: JSON, then a NUL byte.
fn encode(
    id: u64,
    session: Option<&str>,
    method: &str,
    params: &Value,
) -> Result<Vec<u8>, BrowserError> {
    let message = Outgoing {
        id,
        method,
        params,
        session,
    };
    let mut bytes = serde_json::to_vec(&message)
        .map_err(|e| BrowserError::Refused(format!("{method}: {e}")))?;
    bytes.push(0);
    Ok(bytes)
}

#[derive(Deserialize)]
struct Incoming {
    id: Option<u64>,
    result: Option<Value>,
    error: Option<ProtocolError>,
    method: Option<String>,
    params: Option<Value>,
    #[serde(rename = "sessionId")]
    session: Option<String>,
}

#[derive(Deserialize)]
struct ProtocolError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

enum Route {
    Lifecycle,
    Noise,
    Frame,
}

fn route(method: &str) -> Route {
    if method == "Page.screencastFrame" {
        Route::Frame
    } else if ["Runtime.", "Log.", "Network."]
        .iter()
        .any(|domain| method.starts_with(domain))
    {
        Route::Noise
    } else {
        Route::Lifecycle
    }
}

/// The reader's side: delivers replies and events and never waits on anyone.
struct Router {
    shared: Arc<Shared>,
    commands: Sender<Vec<u8>>,
    events: Sender<Event>,
    noise: Sender<Event>,
    frame_tx: Sender<Event>,
    frame_rx: Receiver<Event>,
}

impl Router {
    fn dispatch(&self, bytes: &[u8]) {
        let Ok(message) = serde_json::from_slice::<Incoming>(bytes) else {
            return;
        };
        if let Some(id) = message.id {
            self.reply(id, message.result, message.error);
            return;
        }
        let Some(method) = message.method else {
            return;
        };
        let event = Event {
            session: message.session,
            method,
            params: message.params.unwrap_or(Value::Null),
        };
        match route(&event.method) {
            Route::Lifecycle => {
                // Unbounded: fails only once every receiver is gone, and then nobody listens.
                let _ = self.events.try_send(event);
            }
            Route::Noise => {
                if let Err(TrySendError::Full(_)) = self.noise.try_send(event) {
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Route::Frame => self.offer_frame(event),
        }
    }

    fn reply(&self, id: u64, result: Option<Value>, error: Option<ProtocolError>) {
        let caller = self.shared.pending().as_mut().and_then(|p| p.remove(&id));
        let Some(caller) = caller else {
            return;
        };
        let reply = match error {
            Some(ProtocolError { code, message }) => Err(BrowserError::Protocol { code, message }),
            None => Ok(result.unwrap_or(Value::Null)),
        };
        // A slot of one, used once: never full.
        let _ = caller.try_send(reply);
    }

    /// Keeps only the newest frame; the one it replaces is acknowledged here, so Chromium
    /// keeps sending. The ack is queued for the writer, its reply is never awaited.
    fn offer_frame(&self, frame: Event) {
        if let Ok(replaced) = self.frame_rx.try_recv() {
            self.ack(&replaced);
        }
        let _ = self.frame_tx.try_send(frame);
    }

    fn ack(&self, frame: &Event) {
        let params = json!({ "sessionId": frame.params["sessionId"] });
        let id = self.shared.next_id();
        if let Ok(bytes) = encode(
            id,
            frame.session.as_deref(),
            "Page.screencastFrameAck",
            &params,
        ) {
            let _ = self.commands.try_send(bytes);
        }
    }
}

/// The reader ended, on EOF, on a read error or because `Cdp` was dropped: every pending call
/// ends with `Closed`, the writer stops, and the event channels close with the senders.
impl Drop for Router {
    fn drop(&mut self) {
        self.shared.pending().take();
        self.commands.close();
    }
}

async fn read_loop<R: AsyncRead + Unpin>(mut reader: R, router: Router) {
    let mut splitter = Splitter::default();
    let mut chunk = vec![0; 256 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => splitter.feed(&chunk[..n], |message| router.dispatch(message)),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(mut writer: W, queue: Receiver<Vec<u8>>) {
    while let Ok(bytes) = queue.recv().await {
        if writer.write_all(&bytes).await.is_err() {
            break;
        }
    }
    queue.close();
}

/// Splits the byte stream from fd 4 into messages, keeping an unfinished tail.
#[derive(Default)]
struct Splitter {
    buf: Vec<u8>,
}

impl Splitter {
    fn feed(&mut self, data: &[u8], mut each: impl FnMut(&[u8])) {
        let mut scan = self.buf.len();
        self.buf.extend_from_slice(data);
        let mut start = 0;
        while let Some(at) = self.buf[scan..].iter().position(|&b| b == 0) {
            let end = scan + at;
            if end > start {
                each(&self.buf[start..end]);
            }
            start = end + 1;
            scan = start;
        }
        self.buf.drain(..start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use smol::Async;
    use smol::io::{AsyncReadExt, AsyncWriteExt};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    /// The Chromium side of a fake pipe.
    struct Peer {
        stream: Async<UnixStream>,
        splitter: Splitter,
        inbox: std::collections::VecDeque<Value>,
    }

    impl Peer {
        async fn command(&mut self) -> Value {
            let mut chunk = [0u8; 4096];
            while self.inbox.is_empty() {
                let n = self.stream.read(&mut chunk).await.expect("read");
                assert!(n > 0, "the client closed the pipe");
                let inbox = &mut self.inbox;
                self.splitter.feed(&chunk[..n], |m| {
                    inbox.push_back(serde_json::from_slice(m).expect("json"))
                });
            }
            self.inbox.pop_front().expect("a command")
        }

        async fn send(&mut self, message: Value) {
            let mut bytes = serde_json::to_vec(&message).expect("json");
            bytes.push(0);
            self.stream.write_all(&bytes).await.expect("write");
        }
    }

    fn connected() -> (Cdp, Peer) {
        let (ours, theirs) = UnixStream::pair().expect("pair");
        let reader = Async::new(ours.try_clone().expect("clone")).expect("async");
        let writer = Async::new(ours).expect("async");
        let peer = Peer {
            stream: Async::new(theirs).expect("async"),
            splitter: Splitter::default(),
            inbox: Default::default(),
        };
        (Cdp::over(reader, writer), peer)
    }

    async fn within<T>(future: impl Future<Output = T>) -> T {
        smol::future::or(future, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("no answer within 5 s")
        })
        .await
    }

    #[test]
    fn frames_split_on_nul() {
        let mut splitter = Splitter::default();
        let mut out = Vec::new();
        splitter.feed(b"{\"id\":1}\0{\"method\":\"X\"}\0{\"id", |m| {
            out.push(m.to_vec())
        });
        assert_eq!(
            out,
            [b"{\"id\":1}".to_vec(), b"{\"method\":\"X\"}".to_vec()]
        );
        out.clear();
        splitter.feed(b"\":2}\0", |m| out.push(m.to_vec()));
        assert_eq!(out, [b"{\"id\":2}".to_vec()]);
    }

    #[test]
    fn a_reply_wakes_its_caller_only() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let first = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let second =
                smol::spawn(cdp.call(Some("S1"), "Runtime.evaluate", json!({"expression": "1"})));
            let a = peer.command().await;
            let b = peer.command().await;
            let (version, evaluate) = if a["method"] == "Browser.getVersion" {
                (a, b)
            } else {
                (b, a)
            };
            assert_eq!(evaluate["sessionId"], "S1");
            assert!(version.get("sessionId").is_none());
            peer.send(json!({"id": evaluate["id"], "result": {"value": 1}, "sessionId": "S1"}))
                .await;
            peer.send(json!({"id": version["id"], "result": {"product": "Hôtel Brumelonde"}}))
                .await;
            assert_eq!(second.await, Ok(json!({"value": 1})));
            assert_eq!(first.await, Ok(json!({"product": "Hôtel Brumelonde"})));
        }));
    }

    #[test]
    fn a_protocol_error_reaches_its_caller() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let call = smol::spawn(cdp.call(None, "Nope.nothing", json!({})));
            let command = peer.command().await;
            peer.send(json!({"id": command["id"], "error": {"code": -32601, "message": "'Nope.nothing' wasn't found"}})).await;
            assert_eq!(
                call.await,
                Err(BrowserError::Protocol {
                    code: -32601,
                    message: "'Nope.nothing' wasn't found".into()
                })
            );
        }));
    }

    #[test]
    fn a_closed_pipe_fails_every_pending_call() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let events = cdp.events();
            let first = smol::spawn(cdp.call(None, "A.a", json!({})));
            let second = smol::spawn(cdp.call(None, "B.b", json!({})));
            peer.command().await;
            peer.command().await;
            drop(peer);
            assert_eq!(first.await, Err(BrowserError::Closed));
            assert_eq!(second.await, Err(BrowserError::Closed));
            assert!(
                events.recv().await.is_err(),
                "events() closes with the pipe"
            );
            assert_eq!(
                cdp.call(None, "C.c", json!({})).await,
                Err(BrowserError::Closed)
            );
        }));
    }

    #[test]
    fn dropping_cdp_fails_the_call_in_flight() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let call = smol::spawn(cdp.call(None, "A.a", json!({})));
            peer.command().await;
            drop(cdp);
            assert_eq!(call.await, Err(BrowserError::Closed));
        }));
    }

    #[test]
    fn events_take_their_route() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for method in [
                "Target.attachedToTarget",
                "Runtime.consoleAPICalled",
                "Page.loadEventFired",
                "Log.entryAdded",
                "Security.certificateError",
                "Network.requestWillBeSent",
            ] {
                peer.send(json!({"method": method, "params": {}, "sessionId": "S1"}))
                    .await;
            }
            let events = cdp.events();
            let mut lifecycle = Vec::new();
            for _ in 0..3 {
                lifecycle.push(events.recv().await.expect("event").method);
            }
            assert_eq!(
                lifecycle,
                [
                    "Target.attachedToTarget",
                    "Page.loadEventFired",
                    "Security.certificateError"
                ]
            );
            let noise = cdp.noise();
            let mut page = Vec::new();
            for _ in 0..3 {
                page.push(noise.recv().await.expect("noise").method);
            }
            assert_eq!(
                page,
                [
                    "Runtime.consoleAPICalled",
                    "Log.entryAdded",
                    "Network.requestWillBeSent"
                ]
            );
        }));
    }

    #[test]
    fn a_full_noise_channel_drops_and_counts() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for _ in 0..1030 {
                peer.send(json!({"method": "Log.entryAdded", "params": {}}))
                    .await;
            }
            peer.send(json!({"method": "Page.loadEventFired", "params": {}}))
                .await;
            let loaded = cdp.events().recv().await.expect("event");
            assert_eq!(loaded.method, "Page.loadEventFired");
            assert_eq!(cdp.dropped(), 6);
            assert_eq!(cdp.noise().len(), 1024);
        }));
    }

    #[test]
    fn a_replaced_frame_is_acknowledged_by_the_reader() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for frame in [1, 2] {
                peer.send(json!({
                    "method": "Page.screencastFrame",
                    "params": {"data": "", "sessionId": frame, "metadata": {}},
                    "sessionId": "S1",
                }))
                .await;
            }
            let ack = peer.command().await;
            assert_eq!(ack["method"], "Page.screencastFrameAck");
            assert_eq!(ack["params"], json!({"sessionId": 1}));
            assert_eq!(ack["sessionId"], "S1");
            let newest = cdp.frames().recv().await.expect("frame");
            assert_eq!(newest.params["sessionId"], 2);
            assert!(cdp.frames().is_empty());
            assert!(cdp.events().is_empty(), "frames never reach events()");
        }));
    }
}
