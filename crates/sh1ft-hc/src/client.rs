//! One framed connection to herdr-core. A reader thread routes channel-0 replies to their
//! pending calls and every other channel to the receiver registered for it.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::events::{self, EventParser, SubscribeReply};
use crate::types::{AttachReply, ListReply, ReadReply, WaitResult};
use crate::wire::{self, CREDIT, DATA, Frame};
use crate::{
    AttachRequest, CoreEvent, EventStream, HcError, Hello, RunRequest, ServerStatus, Stream,
    SubscribeFilter, TerminalInfo, WaitOutcome,
};

/// Lines of history `wait` returns above the screen.
const WAIT_OUTPUT_LINES: u32 = 200;

type Reply = Result<Value, HcError>;
/// Takes the frames of one channel; returns false once it wants no more.
type Sink = Box<dyn FnMut(Frame) -> bool + Send>;

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    writer: Mutex<UnixStream>,
    hello: Hello,
    next_id: AtomicU64,
    /// Shared with the reader thread, which must not own `Inner`: dropping the last `Client`
    /// shuts the socket down, and that is what ends the thread.
    routes: Arc<Mutex<Routes>>,
}

#[derive(Default)]
struct Routes {
    closed: bool,
    pending: HashMap<u64, oneshot::Sender<Reply>>,
    channels: HashMap<u32, Sink>,
    /// Frames that reached a channel before its owner registered it (the attach reply and the
    /// first paint can be read back to back).
    early: HashMap<u32, Vec<Frame>>,
    /// Channels given up: their late frames (the core's answering CLOSE) are dropped.
    retired: HashSet<u32>,
    /// Dropped when the connection ends, which wakes each [`Client::closed`].
    on_close: Vec<oneshot::Sender<()>>,
}

/// How long the core has to answer the hello and a restart.
pub const CORE_TIMEOUT: Duration = Duration::from_secs(10);

fn timeout(after: Duration) -> HcError {
    HcError::Timeout(format!("{}", after.as_secs_f32()))
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

impl Client {
    /// Connects, says hello in framed mode and starts the reader thread; gives up after
    /// [`CORE_TIMEOUT`] without an answer.
    pub fn connect(socket: &Path) -> Result<Client, HcError> {
        Client::connect_timeout(socket, CORE_TIMEOUT)
    }

    /// [`Client::connect`], waiting at most `after` for the hello's answer.
    pub fn connect_timeout(socket: &Path, after: Duration) -> Result<Client, HcError> {
        Client::from_stream_within(UnixStream::connect(socket)?, Some(after))
    }

    #[cfg(test)]
    pub(crate) fn from_stream(stream: UnixStream) -> Result<Client, HcError> {
        Client::from_stream_within(stream, None)
    }

    fn from_stream_within(stream: UnixStream, after: Option<Duration>) -> Result<Client, HcError> {
        if after.is_some() {
            stream.set_read_timeout(after)?;
        }
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut writer = stream;
        let hello =
            json!({"jsonrpc": "2.0", "id": 0, "method": "hello", "params": {"framed": true}});
        writer.write_all(format!("{hello}\n").as_bytes())?;
        let mut line = String::new();
        let read = reader.read_line(&mut line).map_err(|e| match after {
            Some(after) if timed_out(&e) => timeout(after),
            _ => HcError::Io(e),
        })?;
        if read == 0 {
            return Err(HcError::Closed);
        }
        // The reader thread then waits as long as the connection lives. macOS refuses the
        // option on a socket whose peer already left: the reader then sees the end at once.
        if after.is_some() {
            let _ = writer.set_read_timeout(None);
        }
        let reply: Value =
            serde_json::from_str(&line).map_err(|e| HcError::Protocol(format!("hello: {e}")))?;
        if let Some(error) = reply.get("error") {
            return Err(HcError::from_rpc(error));
        }
        if reply["result"]["framed"] != json!(true) {
            return Err(HcError::Protocol(
                "hello: core did not switch to framed mode".into(),
            ));
        }
        let hello: Hello = serde_json::from_value(reply["result"].clone())
            .map_err(|e| HcError::Protocol(format!("hello: {e}")))?;
        let inner = Arc::new(Inner {
            writer: Mutex::new(writer),
            hello,
            next_id: AtomicU64::new(1),
            routes: Arc::default(),
        });
        let routes = Arc::clone(&inner.routes);
        std::thread::Builder::new()
            .name("herdr-core reader".into())
            .spawn(move || read_loop(&routes, reader))?;
        Ok(Client { inner })
    }

    pub fn hello(&self) -> &Hello {
        &self.inner.hello
    }

    /// One JSON-RPC call on channel 0.
    pub async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> Result<R, HcError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let (tx, rx) = oneshot::channel();
        {
            let mut routes = self.inner.routes.lock().expect("routes lock");
            if routes.closed {
                return Err(HcError::Closed);
            }
            routes.pending.insert(id, tx);
        }
        if let Err(e) = self.write_frame(0, DATA, request.to_string().as_bytes()) {
            self.inner
                .routes
                .lock()
                .expect("routes lock")
                .pending
                .remove(&id);
            return Err(e);
        }
        let result = rx.await.map_err(|_| HcError::Closed)??;
        serde_json::from_value(result).map_err(|e| HcError::Protocol(format!("{method}: {e}")))
    }

    pub async fn server_status(&self) -> Result<ServerStatus, HcError> {
        self.call("server.status", json!({})).await
    }

    /// Asks the core to hand its programs to the next core and exit; await [`Client::closed`]
    /// for the exit.
    pub async fn server_restart(&self) -> Result<(), HcError> {
        self.server_restart_within(CORE_TIMEOUT).await
    }

    /// [`Client::server_restart`], giving up when the core has not answered after `after`.
    pub async fn server_restart_within(&self, after: Duration) -> Result<(), HcError> {
        let _: Value = self.call_within("server.restart", json!({}), after).await?;
        Ok(())
    }

    /// Stops the core and its programs; the connection ends with it. Kept terminals still
    /// there come back with new shells at the next start: kill and remove them first.
    pub async fn server_stop(&self) -> Result<(), HcError> {
        let _: Value = self.call("server.stop", json!({})).await?;
        Ok(())
    }

    /// [`Client::call`], failing with [`HcError::Timeout`] when no answer came after `after`.
    pub async fn call_within<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
        after: Duration,
    ) -> Result<R, HcError> {
        let (tx, rx) = oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("herdr-core timeout".into())
            .spawn(move || {
                std::thread::sleep(after);
                let _ = tx.send(());
            })?;
        let call = std::pin::pin!(self.call(method, params));
        match futures::future::select(call, rx).await {
            futures::future::Either::Left((result, _)) => result,
            futures::future::Either::Right(_) => Err(timeout(after)),
        }
    }

    /// Resolves once the connection has ended (at once if it already has).
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        let (tx, rx) = oneshot::channel();
        let mut routes = self.inner.routes.lock().expect("routes lock");
        if !routes.closed {
            routes.on_close.push(tx);
        }
        async move {
            let _ = rx.await;
        }
    }

    pub async fn run(&self, req: RunRequest) -> Result<TerminalInfo, HcError> {
        self.call("terminal.run", req).await
    }

    pub async fn list(&self, all: bool) -> Result<Vec<TerminalInfo>, HcError> {
        let reply: ListReply = self.call("terminal.list", json!({"all": all})).await?;
        Ok(reply.terminals)
    }

    pub async fn kill(&self, terminal: &str) -> Result<(), HcError> {
        self.call::<_, Value>("terminal.kill", json!({"terminal": terminal}))
            .await
            .map(drop)
    }

    /// One terminal's facts, live or finished.
    pub async fn get(&self, terminal: &str) -> Result<TerminalInfo, HcError> {
        self.call("terminal.get", json!({"terminal": terminal}))
            .await
    }

    /// The screen plus `lines` of history above it, as text.
    pub async fn read(&self, terminal: &str, lines: u32) -> Result<String, HcError> {
        let reply: ReadReply = self
            .call(
                "terminal.read",
                json!({"terminal": terminal, "lines": lines}),
            )
            .await?;
        Ok(reply.text)
    }

    /// Waits until the terminal stops working, or `timeout_s` seconds pass (`working` is then
    /// still true), and returns how it ended with the text it left on screen.
    pub async fn wait(&self, terminal: &str, timeout_s: u32) -> Result<WaitOutcome, HcError> {
        let result: WaitResult = self
            .call(
                "terminal.wait",
                json!({"terminal": terminal, "timeout": timeout_s}),
            )
            .await?;
        // A child started with `rm` may be gone by now: the wait still succeeded, so a failed
        // read only loses the text, never the exit code.
        let output = match self.read(terminal, WAIT_OUTPUT_LINES).await {
            Ok(text) => text,
            Err(_) if result.ended => String::new(),
            Err(error) => return Err(error),
        };
        Ok(WaitOutcome::new(result, output))
    }

    /// Presses the stop key (esc for an agent, else ctrl+c). Never escalates.
    pub async fn interrupt(&self, terminal: &str) -> Result<(), HcError> {
        self.call::<_, Value>("terminal.interrupt", json!({"terminal": terminal}))
            .await
            .map(drop)
    }

    pub async fn rm(&self, terminal: &str) -> Result<(), HcError> {
        self.call::<_, Value>("terminal.rm", json!({"terminal": terminal}))
            .await
            .map(drop)
    }

    /// Pastes `text` into `terminal` and presses Enter (`terminal.send`). Never forced: the core
    /// refuses a program that is `blocked` (`HcError::Rpc` of kind `blocked`), which may be
    /// waiting on a permission dialog the text would answer.
    pub async fn send(&self, terminal: &str, text: &str) -> Result<(), HcError> {
        self.call::<_, Value>("terminal.send", json!({"terminal": terminal, "text": text}))
            .await
            .map(drop)
    }

    /// Attaches to a live terminal. Output that arrives before the reply is kept, in order.
    pub async fn attach(&self, req: AttachRequest) -> Result<Stream, HcError> {
        let reply: AttachReply = self.call("terminal.attach", req).await?;
        let automatic =
            reply.automatic_input && self.hello().features.iter().any(|f| f == "automatic_input");
        Ok(Stream::open(self, reply.channel, automatic))
    }

    /// Follows terminal events: a `Snapshot` first, then every change.
    pub async fn subscribe(&self, filter: SubscribeFilter) -> Result<EventStream, HcError> {
        let reply: SubscribeReply = self.call("events.subscribe", filter).await?;
        let channel = reply
            .channel
            .ok_or_else(|| HcError::Protocol("events.subscribe: no channel".into()))?;
        let (tx, events) = mpsc::unbounded();
        let _ = tx.unbounded_send(CoreEvent::Snapshot(reply.terminals));
        // The sink lives in the routing table: it must not keep the connection alive.
        let weak = Arc::downgrade(&self.inner);
        let credit = move |amount: &[u8]| {
            if let Some(inner) = weak.upgrade() {
                let _ = Client { inner }.write_frame(channel, CREDIT, amount);
            }
        };
        self.register(
            channel,
            events::sink(EventParser::new(reply.seq), tx, credit),
        );
        Ok(EventStream { events })
    }

    /// Hands the frames of `channel` to `sink`, starting with any that came early.
    pub(crate) fn register(&self, channel: u32, sink: impl FnMut(Frame) -> bool + Send + 'static) {
        let mut sink: Sink = Box::new(sink);
        let mut routes = self.inner.routes.lock().expect("routes lock");
        if routes.closed {
            return;
        }
        for frame in routes.early.remove(&channel).unwrap_or_default() {
            if !sink(frame) {
                routes.retired.insert(channel);
                return;
            }
        }
        routes.channels.insert(channel, sink);
    }

    pub(crate) fn unregister(&self, channel: u32) {
        let mut routes = self.inner.routes.lock().expect("routes lock");
        routes.channels.remove(&channel);
        routes.early.remove(&channel);
        routes.retired.insert(channel);
    }

    /// Writes one frame.
    pub(crate) fn write_frame(
        &self,
        channel: u32,
        kind: u8,
        payload: &[u8],
    ) -> Result<(), HcError> {
        let frame = wire::encode(channel, kind, payload);
        self.inner
            .writer
            .lock()
            .expect("writer lock")
            .write_all(&frame)?;
        Ok(())
    }
}

fn read_loop(routes: &Mutex<Routes>, mut reader: BufReader<UnixStream>) {
    while let Ok(Some(frame)) = wire::read_frame(&mut reader) {
        route(routes, frame);
    }
    let mut routes = routes.lock().expect("routes lock");
    routes.closed = true;
    for (_, tx) in routes.pending.drain() {
        let _ = tx.send(Err(HcError::Closed));
    }
    routes.channels.clear();
    routes.early.clear();
    routes.on_close.clear();
}

fn route(routes: &Mutex<Routes>, frame: Frame) {
    if frame.channel == 0 {
        if frame.kind == DATA {
            reply(routes, &frame.payload);
        }
        return;
    }
    let mut routes = routes.lock().expect("routes lock");
    let channel = frame.channel;
    if let Some(sink) = routes.channels.get_mut(&channel) {
        if !sink(frame) {
            routes.channels.remove(&channel);
            routes.retired.insert(channel);
        }
    } else if !routes.retired.contains(&channel) {
        routes.early.entry(channel).or_default().push(frame);
    }
}

fn reply(routes: &Mutex<Routes>, payload: &[u8]) {
    let Ok(reply) = serde_json::from_slice::<Value>(payload) else {
        return;
    };
    let Some(id) = reply.get("id").and_then(Value::as_u64) else {
        return;
    };
    let Some(tx) = routes.lock().expect("routes lock").pending.remove(&id) else {
        return;
    };
    let result = match reply.get("error") {
        Some(error) => Err(HcError::from_rpc(error)),
        None => Ok(reply.get("result").cloned().unwrap_or(Value::Null)),
    };
    let _ = tx.send(result);
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Ends the reader thread, which holds the other half.
        if let Ok(writer) = self.writer.lock() {
            let _ = writer.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Read;

    /// A fake core on one end of a socket pair: answers hello, then reports what it reads.
    pub(crate) fn fake_core(core: UnixStream) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(core.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": 0, "result": {"generation": 1, "version": "0.1.23", "framed": true}});
            (&core).write_all(format!("{reply}\n").as_bytes()).unwrap();
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest).unwrap();
            rest
        })
    }

    /// A core that answers hello, then hangs up.
    fn hanging_up_core(core: UnixStream) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(core.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": 0, "result": {"generation": 1, "version": "0.1.23", "framed": true}});
            (&core).write_all(format!("{reply}\n").as_bytes()).unwrap();
        })
    }

    /// Runs `future` on a thread; None if it has not finished within a second.
    fn within_a_second<F: std::future::Future + Send + 'static>(future: F) -> Option<F::Output>
    where
        F::Output: Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(futures::executor::block_on(future));
        });
        rx.recv_timeout(std::time::Duration::from_secs(1)).ok()
    }

    #[test]
    fn send_never_forces() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        // A core that answers hello, then the first call, and reports that call.
        let core = std::thread::spawn(move || {
            let mut reader = BufReader::new(theirs.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": 0, "result": {"generation": 1, "version": "0.1.23", "framed": true}});
            (&theirs)
                .write_all(format!("{reply}\n").as_bytes())
                .unwrap();
            let frame = wire::read_frame(&mut reader).unwrap().unwrap();
            let request: Value = serde_json::from_slice(&frame.payload).unwrap();
            let answer = json!({"jsonrpc": "2.0", "id": request["id"], "result": {"turn": 1}});
            (&theirs)
                .write_all(&wire::encode(0, DATA, answer.to_string().as_bytes()))
                .unwrap();
            request
        });
        let client = Client::from_stream(ours).unwrap();
        let sending = {
            let client = client.clone();
            async move { client.send("t3", "Review comments on your changes:").await }
        };
        assert!(matches!(within_a_second(sending), Some(Ok(()))));
        let request = core.join().unwrap();
        assert_eq!(request["method"], "terminal.send");
        assert_eq!(
            request["params"],
            json!({"terminal": "t3", "text": "Review comments on your changes:"})
        );
    }

    #[test]
    fn wait_keeps_the_exit_when_the_terminal_is_gone() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        // A core that answers the wait, then fails the read like a removed terminal.
        let core = std::thread::spawn(move || {
            let mut reader = BufReader::new(theirs.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": 0, "result": {"generation": 1, "version": "0.1.23", "framed": true}});
            (&theirs)
                .write_all(format!("{reply}\n").as_bytes())
                .unwrap();
            let frame = wire::read_frame(&mut reader).unwrap().unwrap();
            let request: Value = serde_json::from_slice(&frame.payload).unwrap();
            let answer = json!({"jsonrpc": "2.0", "id": request["id"], "result": {"terminal": "t4", "ended": true, "reason": "exit", "exit_code": 2, "turn": 0, "children": []}});
            (&theirs)
                .write_all(&wire::encode(0, DATA, answer.to_string().as_bytes()))
                .unwrap();
            let frame = wire::read_frame(&mut reader).unwrap().unwrap();
            let request: Value = serde_json::from_slice(&frame.payload).unwrap();
            let answer = json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32000, "message": "not_found", "data": {"kind": "not_found"}}});
            (&theirs)
                .write_all(&wire::encode(0, DATA, answer.to_string().as_bytes()))
                .unwrap();
        });
        let client = Client::from_stream(ours).unwrap();
        let waiting = async move { client.wait("t4", 5).await };
        let outcome = within_a_second(waiting).unwrap().unwrap();
        core.join().unwrap();
        assert_eq!(outcome.exit_code, Some(2));
        assert_eq!(outcome.state, "exit");
        assert_eq!(outcome.output, "");
    }

    #[test]
    fn closed_resolves_when_the_core_hangs_up() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let core = hanging_up_core(theirs);
        let client = Client::from_stream(ours).unwrap();
        let waiting = client.closed();
        core.join().unwrap();
        assert!(within_a_second(waiting).is_some());
        assert!(
            within_a_second(client.closed()).is_some(),
            "already closed resolves at once"
        );
    }

    #[test]
    fn closed_waits_while_the_core_is_there() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let _core = fake_core(theirs);
        let client = Client::from_stream(ours).unwrap();
        assert!(within_a_second(client.closed()).is_none());
    }

    #[test]
    fn dropping_the_client_closes_the_connection() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let core = fake_core(theirs);
        let client = Client::from_stream(ours).unwrap();
        drop(client);
        assert!(
            core.join().unwrap().is_empty(),
            "the fake core reads end of stream"
        );
    }
}
