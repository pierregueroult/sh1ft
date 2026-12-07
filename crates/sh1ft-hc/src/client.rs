//! One framed connection to herdr-core. A reader thread routes channel-0 replies to their
//! pending calls and every other channel to the receiver registered for it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::{mpsc, oneshot};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::wire::{self, DATA, Frame};
use crate::{HcError, Hello, ServerStatus};

type Reply = Result<Value, HcError>;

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
    channels: HashMap<u32, mpsc::UnboundedSender<Frame>>,
}

impl Client {
    /// Connects, says hello in framed mode and starts the reader thread.
    pub fn connect(socket: &Path) -> Result<Client, HcError> {
        Client::from_stream(UnixStream::connect(socket)?)
    }

    fn from_stream(stream: UnixStream) -> Result<Client, HcError> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut writer = stream;
        let hello =
            json!({"jsonrpc": "2.0", "id": 0, "method": "hello", "params": {"framed": true}});
        writer.write_all(format!("{hello}\n").as_bytes())?;
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(HcError::Closed);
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
        if let Err(e) = self.send(0, DATA, request.to_string().as_bytes()) {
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

    /// Writes one frame.
    pub(crate) fn send(&self, channel: u32, kind: u8, payload: &[u8]) -> Result<(), HcError> {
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
}

fn route(routes: &Mutex<Routes>, frame: Frame) {
    if frame.channel == 0 {
        if frame.kind == DATA {
            reply(routes, &frame.payload);
        }
        return;
    }
    let routes = routes.lock().expect("routes lock");
    if let Some(tx) = routes.channels.get(&frame.channel) {
        let _ = tx.unbounded_send(frame);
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
mod tests {
    use super::*;
    use std::io::Read;

    /// A fake core on one end of a socket pair: answers hello, then reports what it reads.
    fn fake_core(core: UnixStream) -> std::thread::JoinHandle<usize> {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(core.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let reply = json!({"jsonrpc": "2.0", "id": 0, "result": {"generation": 1, "version": "0.1.23", "framed": true}});
            (&core).write_all(format!("{reply}\n").as_bytes()).unwrap();
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest).unwrap()
        })
    }

    #[test]
    fn dropping_the_client_closes_the_connection() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let core = fake_core(theirs);
        let client = Client::from_stream(ours).unwrap();
        drop(client);
        assert_eq!(core.join().unwrap(), 0, "the fake core reads end of stream");
    }
}
