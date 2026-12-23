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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Page noise waiting to be read; beyond it, noise is dropped and counted.
const NOISE_CAPACITY: usize = 1024;

/// Past this, an empty splitter buffer gives its memory back (a screenshot can grow it to
/// hundreds of MiB).
const KEPT_CAPACITY: usize = 1024 * 1024;

/// The largest message the reader reassembles; past it the pipe counts as broken. A full-page
/// screenshot comes back as base64 inside one message.
const MESSAGE_LIMIT: usize = 256 * 1024 * 1024;

/// Events delivered without loss, the ones a wait or an answer depends on. Every other method,
/// unknown ones included, is noise unless recorded: bounded, dropped and counted.
const LIFECYCLE: [&str; 12] = [
    "Page.loadEventFired",
    "Page.frameNavigated",
    "Page.navigatedWithinDocument",
    "Page.lifecycleEvent",
    "Page.javascriptDialogOpening",
    "Page.javascriptDialogClosed",
    "Runtime.executionContextCreated",
    "Runtime.executionContextDestroyed",
    "Runtime.executionContextsCleared",
    "Security.certificateError",
    "Target.",
    "Inspector.",
];

/// Events the reader hands to the `Recorder` itself, in order and without loss: the task's
/// console and requests.
const RECORD: [&str; 9] = [
    "Runtime.consoleAPICalled",
    "Runtime.exceptionThrown",
    "Log.entryAdded",
    "Network.requestWillBeSent",
    "Network.requestWillBeSentExtraInfo",
    "Network.responseReceived",
    "Network.responseReceivedExtraInfo",
    "Network.loadingFinished",
    "Network.loadingFailed",
];

/// Both recorded, as the navigation mark in order with the console, and lifecycle.
const MARK: &str = "Page.frameNavigated";

/// Where the reader writes the events of `RECORD` and `MARK`. Called on the reader's task for
/// each one, in order: it must return at once, never wait on a lock held across I/O.
pub trait Recorder: Send + Sync {
    fn record(&self, event: &Event);
}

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
    /// Whether the reader acknowledges a frame it replaces in the slot: off once nobody reads
    /// the frames, so Chromium stops sending.
    ack_replaced: AtomicBool,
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
    /// Starts Chromium on the pipe; the child is killed when dropped. The page's console and
    /// requests go to `recorder`.
    pub fn launch(
        exe: &Path,
        profile: &Path,
        recorder: Arc<dyn Recorder>,
    ) -> Result<(Cdp, smol::process::Child), BrowserError> {
        let (child, reader, writer) = launch::spawn(exe, profile)?;
        let io = |e: std::io::Error| BrowserError::Launch(e.to_string());
        let cdp = Cdp::over(
            Async::new(reader).map_err(io)?,
            Async::new(writer).map_err(io)?,
            recorder,
        );
        Ok((cdp, child))
    }

    fn over<R, W>(reader: R, writer: W, recorder: Arc<dyn Recorder>) -> Cdp
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Cdp::over_limited(reader, writer, MESSAGE_LIMIT, recorder)
    }

    fn over_limited<R, W>(reader: R, writer: W, limit: usize, recorder: Arc<dyn Recorder>) -> Cdp
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let shared = Arc::new(Shared {
            next_id: AtomicU64::new(1),
            pending: Mutex::new(Some(HashMap::new())),
            dropped: AtomicU64::new(0),
            ack_replaced: AtomicBool::new(true),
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
            recorder,
        };
        Cdp {
            shared,
            commands,
            events,
            noise,
            frames,
            _reader: smol::spawn(read_loop(reader, router, Splitter::limited(limit))),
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

    /// Queues a command whose reply nobody waits for; it is dropped when it comes.
    pub(crate) fn fire(&self, session: Option<&str>, method: &str, params: Value) {
        let id = self.shared.next_id();
        if let Ok(bytes) = encode(id, session, method, &params) {
            // Fails only once the writer has stopped, and then nothing can be sent.
            let _ = self.commands.try_send(bytes);
        }
    }

    /// Ends the caller side: every pending call and every later one answers `Closed` at once.
    /// Commands already queued, a `Browser.close` among them, are still written.
    pub(crate) fn shut(&self) {
        self.shared.pending().take();
    }

    /// The lifecycle events a wait or an answer depends on (`LIFECYCLE`). Unbounded.
    pub fn events(&self) -> Receiver<Event> {
        self.events.clone()
    }

    /// Every other event, unknown ones included, at most 1024 waiting.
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

    /// Whether the reader acknowledges a frame it replaces in the slot (on at first).
    pub(crate) fn ack_replaced_frames(&self, on: bool) {
        self.shared.ack_replaced.store(on, Ordering::Relaxed);
    }

    /// Empties the frame slot, acknowledging the frame it held, so a later screencast starts
    /// from a fresh frame and Chromium counts no frame in flight.
    pub(crate) fn clear_frames(&self) {
        while let Ok(frame) = self.frames.try_recv() {
            self.fire(
                frame.session.as_deref(),
                "Page.screencastFrameAck",
                json!({ "sessionId": frame.params["sessionId"] }),
            );
        }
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
    Record,
    /// Recorded, then sent as a lifecycle event.
    RecordAndLifecycle,
    Noise,
    Frame,
}

/// A name ending in `.` stands for its whole domain; any other must match exactly.
fn route(method: &str) -> Route {
    let lifecycle = LIFECYCLE.iter().any(|name| {
        if name.ends_with('.') {
            method.starts_with(name)
        } else {
            method == *name
        }
    });
    if method == "Page.screencastFrame" {
        Route::Frame
    } else if method == MARK {
        Route::RecordAndLifecycle
    } else if lifecycle {
        Route::Lifecycle
    } else if RECORD.contains(&method) {
        Route::Record
    } else {
        Route::Noise
    }
}

/// The `id` of a message, read without parsing the rest: the number after the key `id` of the
/// top-level object, whatever its depth below.
fn reply_id(bytes: &[u8]) -> Option<u64> {
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let start = i + 1;
                i = start;
                while *bytes.get(i)? != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                let key = &bytes[start..i];
                i += 1;
                let after = bytes[i..].trim_ascii_start();
                if let (1, b"id", Some(value)) = (depth, key, after.strip_prefix(b":")) {
                    let value = value.trim_ascii_start();
                    let end = value.iter().position(|b| !b.is_ascii_digit())?;
                    return std::str::from_utf8(&value[..end]).ok()?.parse().ok();
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The reader's side: delivers replies and events and never waits on anyone.
struct Router {
    shared: Arc<Shared>,
    commands: Sender<Vec<u8>>,
    events: Sender<Event>,
    noise: Sender<Event>,
    frame_tx: Sender<Event>,
    frame_rx: Receiver<Event>,
    recorder: Arc<dyn Recorder>,
}

impl Router {
    fn dispatch(&self, bytes: &[u8]) {
        let message = match serde_json::from_slice::<Incoming>(bytes) {
            Ok(message) => message,
            Err(error) => {
                // A reply serde_json cannot read (deeper than its 128 levels) still ends its
                // call, which would otherwise wait for its whole timeout.
                if let Some(id) = reply_id(bytes) {
                    let message = format!("the browser's reply could not be read: {error}");
                    self.reply(id, None, Some(ProtocolError { code: 0, message }));
                }
                return;
            }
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
            Route::Lifecycle => self.lifecycle(event),
            Route::Record => self.recorder.record(&event),
            Route::RecordAndLifecycle => {
                self.recorder.record(&event);
                self.lifecycle(event);
            }
            Route::Noise => {
                if let Err(TrySendError::Full(_)) = self.noise.try_send(event) {
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Route::Frame => self.offer_frame(event),
        }
    }

    fn lifecycle(&self, event: Event) {
        // Unbounded: fails only once every receiver is gone, and then nobody listens.
        let _ = self.events.try_send(event);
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
        if let Ok(replaced) = self.frame_rx.try_recv()
            && self.shared.ack_replaced.load(Ordering::Relaxed)
        {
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

/// Ends on EOF, on a read error or on a message past the limit: no resync, the pipe is broken.
async fn read_loop<R: AsyncRead + Unpin>(mut reader: R, router: Router, mut splitter: Splitter) {
    let mut chunk = vec![0; 256 * 1024];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                if splitter
                    .feed(&chunk[..n], |message| router.dispatch(message))
                    .is_err()
                {
                    break;
                }
            }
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
struct Splitter {
    buf: Vec<u8>,
    limit: usize,
}

/// A message grew past the splitter's limit.
#[derive(Debug, PartialEq)]
struct Overflow;

impl Splitter {
    fn limited(limit: usize) -> Splitter {
        Splitter {
            buf: Vec::new(),
            limit,
        }
    }

    /// Hands out each complete message; fails, delivering nothing more, once a message (whole
    /// or still unfinished) is longer than the limit.
    fn feed(&mut self, data: &[u8], mut each: impl FnMut(&[u8])) -> Result<(), Overflow> {
        let mut scan = self.buf.len();
        self.buf.extend_from_slice(data);
        let mut start = 0;
        while let Some(at) = self.buf[scan..].iter().position(|&b| b == 0) {
            let end = scan + at;
            if end - start > self.limit {
                return Err(Overflow);
            }
            if end > start {
                each(&self.buf[start..end]);
            }
            start = end + 1;
            scan = start;
        }
        self.buf.drain(..start);
        if self.buf.is_empty() && self.buf.capacity() > KEPT_CAPACITY {
            self.buf = Vec::new();
        }
        if self.buf.len() > self.limit {
            return Err(Overflow);
        }
        Ok(())
    }
}

/// A fake Chromium on the other end of a socket pair, for the crate's unit tests.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use smol::Async;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    /// The Chromium side of a fake pipe.
    pub(crate) struct Peer {
        stream: Async<UnixStream>,
        splitter: Splitter,
        inbox: std::collections::VecDeque<Value>,
    }

    impl Peer {
        pub(crate) fn over(stream: UnixStream) -> Peer {
            Peer {
                stream: Async::new(stream).expect("async"),
                splitter: Splitter::limited(MESSAGE_LIMIT),
                inbox: Default::default(),
            }
        }

        pub(crate) async fn command(&mut self) -> Value {
            let mut chunk = [0u8; 4096];
            while self.inbox.is_empty() {
                let n = self.stream.read(&mut chunk).await.expect("read");
                assert!(n > 0, "the client closed the pipe");
                let inbox = &mut self.inbox;
                self.splitter
                    .feed(&chunk[..n], |m| {
                        inbox.push_back(serde_json::from_slice(m).expect("json"))
                    })
                    .expect("under the limit");
            }
            self.inbox.pop_front().expect("a command")
        }

        pub(crate) async fn send(&mut self, message: Value) {
            let mut bytes = serde_json::to_vec(&message).expect("json");
            bytes.push(0);
            self.stream.write_all(&bytes).await.expect("write");
        }
    }

    /// Records nothing.
    pub(crate) struct NoRecord;

    impl Recorder for NoRecord {
        fn record(&self, _event: &Event) {}
    }

    pub(crate) fn connected() -> (Cdp, Peer) {
        connected_recording(Arc::new(NoRecord))
    }

    pub(crate) fn connected_recording(recorder: Arc<dyn Recorder>) -> (Cdp, Peer) {
        let (ours, theirs) = UnixStream::pair().expect("pair");
        let reader = Async::new(ours.try_clone().expect("clone")).expect("async");
        let writer = Async::new(ours).expect("async");
        (Cdp::over(reader, writer, recorder), Peer::over(theirs))
    }

    pub(crate) async fn within<T>(future: impl Future<Output = T>) -> T {
        smol::future::or(future, async {
            smol::Timer::after(Duration::from_secs(5)).await;
            panic!("no answer within 5 s")
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Peer, connected, connected_recording, within};
    use super::*;
    use serde_json::json;
    use smol::Async;
    use std::os::unix::net::UnixStream;

    #[test]
    fn frames_split_on_nul() {
        let mut splitter = Splitter::limited(MESSAGE_LIMIT);
        let mut out = Vec::new();
        let fed = splitter.feed(b"{\"id\":1}\0{\"method\":\"X\"}\0{\"id", |m| {
            out.push(m.to_vec())
        });
        assert_eq!(fed, Ok(()));
        assert_eq!(
            out,
            [b"{\"id\":1}".to_vec(), b"{\"method\":\"X\"}".to_vec()]
        );
        out.clear();
        let fed = splitter.feed(b"\":2}\0", |m| out.push(m.to_vec()));
        assert_eq!(fed, Ok(()));
        assert_eq!(out, [b"{\"id\":2}".to_vec()]);
    }

    #[test]
    fn a_message_past_the_limit_overflows() {
        let mut out = Vec::new();
        let mut splitter = Splitter::limited(8);
        assert_eq!(
            splitter.feed(b"12345678\0", |m| out.push(m.to_vec())),
            Ok(())
        );
        assert_eq!(out, [b"12345678".to_vec()]);
        // Whole in one read, or still unfinished across reads.
        assert_eq!(
            splitter.feed(b"123456789\0", |_| panic!("delivered")),
            Err(Overflow)
        );
        let mut splitter = Splitter::limited(8);
        assert_eq!(splitter.feed(b"12345", |_| panic!("delivered")), Ok(()));
        assert_eq!(
            splitter.feed(b"6789", |_| panic!("delivered")),
            Err(Overflow)
        );
    }

    /// Past the limit the pipe is broken: pending calls end with `Closed`, channels close.
    #[test]
    fn an_oversized_message_breaks_the_pipe() {
        smol::block_on(within(async {
            let (ours, theirs) = UnixStream::pair().expect("pair");
            let reader = Async::new(ours.try_clone().expect("clone")).expect("async");
            let cdp = Cdp::over_limited(
                reader,
                Async::new(ours).expect("async"),
                64,
                Arc::new(super::fake::NoRecord),
            );
            let mut peer = Peer::over(theirs);
            let events = cdp.events();
            let call = smol::spawn(cdp.call(None, "Page.captureScreenshot", json!({})));
            let command = peer.command().await;
            peer.send(json!({"method": "Target.targetCreated", "params": {}}))
                .await;
            let data = "A".repeat(100);
            peer.send(json!({"id": command["id"], "result": {"data": data}}))
                .await;
            assert_eq!(call.await, Err(BrowserError::Closed));
            assert_eq!(
                events.recv().await.expect("the event before").method,
                "Target.targetCreated"
            );
            assert!(events.recv().await.is_err(), "events() closed");
            assert_eq!(
                cdp.call(None, "Browser.getVersion", json!({})).await,
                Err(BrowserError::Closed)
            );
        }));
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
    fn a_reply_too_deep_to_read_still_ends_its_call() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let call = smol::spawn(cdp.call(None, "Runtime.evaluate", json!({})));
            let command = peer.command().await;
            let mut deep = json!("Niveau 200");
            for _ in 0..200 {
                deep = json!({"children": [deep]});
            }
            peer.send(json!({"id": command["id"], "result": {"result": {"value": deep}}}))
                .await;
            let Err(BrowserError::Protocol { message, .. }) = call.await else {
                panic!("an error expected");
            };
            assert!(message.contains("recursion limit"), "{message}");
        }));
    }

    #[test]
    fn the_id_is_read_at_the_top_level_only() {
        assert_eq!(reply_id(br#"{"id":42,"result":{}}"#), Some(42));
        assert_eq!(
            reply_id(br#"{ "result": {"id": 7, "a": "\"id\":9"}, "id" : 12 }"#),
            Some(12)
        );
        assert_eq!(reply_id(br#"{"method":"A.b","params":{"id":3}}"#), None);
        assert_eq!(reply_id(br#"{"sessionId":"id","id":5}"#), Some(5));
        assert_eq!(reply_id(br#"{"id":"#), None);
        assert_eq!(reply_id(br#"{"unterminated"#), None);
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
            let recorder = Arc::new(Kept::default());
            let (cdp, mut peer) = connected_recording(recorder.clone());
            for method in [
                "Target.attachedToTarget",
                "Runtime.consoleAPICalled",
                "Page.loadEventFired",
                "Log.entryAdded",
                "Security.certificateError",
                "Network.requestWillBeSent",
                "Brumelonde.unknownEvent",
                "Page.frameResized",
                "Page.javascriptDialogOpening",
                "Runtime.executionContextCreated",
                "Runtime.exceptionThrown",
                "Runtime.executionContextDestroyed",
                "Network.requestWillBeSentExtraInfo",
                "Runtime.executionContextsCleared",
                "Network.responseReceived",
                "Page.frameRequestedNavigation",
                "Network.responseReceivedExtraInfo",
                "Page.frameDetached",
                "Network.loadingFinished",
                "Network.dataReceived",
                "Network.loadingFailed",
                "Runtime.bindingCalled",
            ] {
                peer.send(json!({"method": method, "params": {}, "sessionId": "S1"}))
                    .await;
            }
            let events = cdp.events();
            let mut lifecycle = Vec::new();
            for _ in 0..7 {
                lifecycle.push(events.recv().await.expect("event").method);
            }
            assert_eq!(
                lifecycle,
                [
                    "Target.attachedToTarget",
                    "Page.loadEventFired",
                    "Security.certificateError",
                    "Page.javascriptDialogOpening",
                    "Runtime.executionContextCreated",
                    "Runtime.executionContextDestroyed",
                    "Runtime.executionContextsCleared",
                ]
            );
            assert!(events.is_empty());
            let noise = cdp.noise();
            let mut page = Vec::new();
            for _ in 0..6 {
                page.push(noise.recv().await.expect("noise").method);
            }
            assert_eq!(
                page,
                [
                    "Brumelonde.unknownEvent",
                    "Page.frameResized",
                    "Page.frameRequestedNavigation",
                    "Page.frameDetached",
                    "Network.dataReceived",
                    "Runtime.bindingCalled",
                ]
            );
            assert!(noise.is_empty());
            assert_eq!(
                recorder.methods(),
                [
                    "Runtime.consoleAPICalled",
                    "Log.entryAdded",
                    "Network.requestWillBeSent",
                    "Runtime.exceptionThrown",
                    "Network.requestWillBeSentExtraInfo",
                    "Network.responseReceived",
                    "Network.responseReceivedExtraInfo",
                    "Network.loadingFinished",
                    "Network.loadingFailed",
                ]
            );
        }));
    }

    #[test]
    fn a_full_noise_channel_drops_and_counts() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for _ in 0..1030 {
                peer.send(json!({"method": "Network.dataReceived", "params": {}}))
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
    fn a_fired_command_is_written_and_its_reply_ignored() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            cdp.fire(
                Some("S1"),
                "Page.handleJavaScriptDialog",
                json!({"accept": false}),
            );
            let fired = peer.command().await;
            assert_eq!(fired["method"], "Page.handleJavaScriptDialog");
            assert_eq!(fired["sessionId"], "S1");
            assert_eq!(fired["params"], json!({"accept": false}));
            peer.send(json!({"id": fired["id"], "result": {}})).await;
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let next = peer.command().await;
            peer.send(json!({"id": next["id"], "result": {"product": "Brumelonde"}}))
                .await;
            assert_eq!(call.await, Ok(json!({"product": "Brumelonde"})));
            assert!(cdp.events().is_empty(), "a reply is never an event");
        }));
    }

    #[test]
    fn shut_ends_calls_at_once_and_still_writes_the_queue() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let pending = smol::spawn(cdp.call(None, "A.a", json!({})));
            peer.command().await;
            cdp.fire(None, "Browser.close", json!({}));
            cdp.shut();
            assert_eq!(pending.await, Err(BrowserError::Closed));
            assert_eq!(
                cdp.call(None, "B.b", json!({})).await,
                Err(BrowserError::Closed)
            );
            assert_eq!(peer.command().await["method"], "Browser.close");
        }));
    }

    /// A certificate error left unanswered stalls its navigation: it must never be dropped.
    #[test]
    fn certificate_errors_survive_a_noise_flood() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for _ in 0..(NOISE_CAPACITY + 10) {
                peer.send(json!({"method": "Network.dataReceived", "params": {}}))
                    .await;
            }
            peer.send(json!({
                "method": "Security.certificateError",
                "params": {"eventId": 7, "requestURL": "https://localhost:8443/"},
                "sessionId": "S1",
            }))
            .await;
            let error = cdp.events().recv().await.expect("event");
            assert_eq!(error.method, "Security.certificateError");
            assert_eq!(error.params["eventId"], 7);
            assert!(cdp.dropped() > 0, "the flood overflowed the noise channel");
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

    #[test]
    fn a_stalled_consumer_never_blocks_replies() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let _noise = cdp.noise();
            for _ in 0..5000 {
                peer.send(
                    json!({"method": "Network.dataReceived", "params": {}, "sessionId": "S1"}),
                )
                .await;
            }
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let command = peer.command().await;
            peer.send(json!({"id": command["id"], "result": {"product": "Brumelonde"}}))
                .await;
            assert_eq!(call.await, Ok(json!({"product": "Brumelonde"})));
            assert!(cdp.dropped() > 0, "the flood overflowed the noise channel");
        }));
    }

    #[test]
    fn lifecycle_events_survive_a_flood() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            for _ in 0..5000 {
                peer.send(
                    json!({"method": "Network.dataReceived", "params": {}, "sessionId": "S1"}),
                )
                .await;
            }
            peer.send(json!({"method": "Page.loadEventFired", "params": {}, "sessionId": "S1"}))
                .await;
            let loaded = cdp.events().recv().await.expect("event");
            assert_eq!(loaded.method, "Page.loadEventFired");
            assert!(cdp.dropped() > 0, "the flood overflowed the noise channel");
        }));
    }

    #[test]
    fn the_splitter_gives_back_a_big_buffer() {
        let mut splitter = Splitter::limited(MESSAGE_LIMIT);
        let mut big = vec![b'A'; 4 * 1024 * 1024];
        big.push(0);
        let mut sizes = Vec::new();
        splitter
            .feed(&big, |m| sizes.push(m.len()))
            .expect("under the limit");
        assert_eq!(sizes, [4 * 1024 * 1024]);
        assert!(
            splitter.buf.capacity() <= 1024 * 1024,
            "{} bytes kept",
            splitter.buf.capacity()
        );
        // A tail still waiting keeps its buffer until it is delivered.
        splitter
            .feed(&big[..2 * 1024 * 1024], |_| panic!("delivered"))
            .expect("under the limit");
        assert!(splitter.buf.capacity() >= 2 * 1024 * 1024);
        splitter
            .feed(b"\0", |m| sizes.push(m.len()))
            .expect("under the limit");
        assert!(splitter.buf.capacity() <= 1024 * 1024);
    }

    #[test]
    fn clearing_frames_empties_the_slot_and_acks_what_it_held() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            peer.send(json!({
                "method": "Page.screencastFrame",
                "params": {"data": "", "sessionId": 4, "metadata": {}},
                "sessionId": "S1",
            }))
            .await;
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let command = peer.command().await;
            peer.send(json!({"id": command["id"], "result": {}})).await;
            call.await.expect("the frame came before this reply");
            assert_eq!(cdp.frames().len(), 1);
            cdp.clear_frames();
            assert!(cdp.frames().is_empty());
            let ack = peer.command().await;
            assert_eq!(ack["method"], "Page.screencastFrameAck");
            assert_eq!(ack["params"], json!({"sessionId": 4}));
            assert_eq!(ack["sessionId"], "S1");
        }));
    }

    /// Records each event's method, in the reader's order.
    #[derive(Default)]
    struct Kept(Mutex<Vec<String>>);

    impl Kept {
        fn methods(&self) -> Vec<String> {
            self.0.lock().expect("kept").clone()
        }
    }

    impl Recorder for Kept {
        fn record(&self, event: &Event) {
            self.0.lock().expect("kept").push(event.method.clone());
        }
    }

    /// Nobody reads the noise and the recorder is called by the reader itself: nothing is lost.
    #[test]
    fn record_events_reach_the_recorder_without_loss() {
        smol::block_on(within(async {
            let recorder = Arc::new(Kept::default());
            let (cdp, mut peer) = connected_recording(recorder.clone());
            for _ in 0..5000 {
                peer.send(
                    json!({"method": "Runtime.consoleAPICalled", "params": {}, "sessionId": "S1"}),
                )
                .await;
            }
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let command = peer.command().await;
            peer.send(json!({"id": command["id"], "result": {"product": "Brumelonde"}}))
                .await;
            assert_eq!(call.await, Ok(json!({"product": "Brumelonde"})));
            // The reply came after the 5,000 events on the pipe: they were all dispatched.
            assert_eq!(recorder.methods().len(), 5000);
            assert_eq!(cdp.dropped(), 0);
            assert!(cdp.noise().is_empty());
            assert!(cdp.events().is_empty());
        }));
    }

    /// The navigation mark is in order with the console entries around it, and the pump gets it.
    #[test]
    fn a_main_frame_navigation_is_recorded_and_lifecycle() {
        smol::block_on(within(async {
            let recorder = Arc::new(Kept::default());
            let (cdp, mut peer) = connected_recording(recorder.clone());
            for method in [
                "Runtime.consoleAPICalled",
                "Page.frameNavigated",
                "Log.entryAdded",
            ] {
                peer.send(
                    json!({"method": method, "params": {"frame": {"id": "F1"}}, "sessionId": "S1"}),
                )
                .await;
            }
            let navigated = cdp.events().recv().await.expect("event");
            assert_eq!(navigated.method, "Page.frameNavigated");
            assert_eq!(navigated.params["frame"]["id"], "F1");
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let command = peer.command().await;
            peer.send(json!({"id": command["id"], "result": {}})).await;
            call.await.expect("the reply");
            assert_eq!(
                recorder.methods(),
                [
                    "Runtime.consoleAPICalled",
                    "Page.frameNavigated",
                    "Log.entryAdded"
                ]
            );
            assert!(cdp.noise().is_empty());
        }));
    }
}
