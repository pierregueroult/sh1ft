//! Minimal herdr-core client: framed connection, JSON-RPC on channel 0, one
//! attached stream. Wire format: repos/herdr-core/crates/herdr-core/src/wire.rs.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

const HEADER: usize = 9;
const MAX_PAYLOAD: usize = 16 << 20;
pub const DATA: u8 = 0;
pub const CREDIT: u8 = 1;
pub const CLOSE: u8 = 2;
pub const RESIZE: u8 = 3;

pub type Frame = (u32, u8, Vec<u8>);

pub struct Connection {
    writer: UnixStream,
    pub frames: Receiver<Frame>,
    next_id: u64,
}

impl Connection {
    pub fn open(socket: &str) -> Result<Connection, String> {
        let stream = UnixStream::connect(socket).map_err(|e| format!("connect {socket}: {e}"))?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut writer = stream;
        writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")
            .map_err(|e| e.to_string())?;
        reader.read_line(&mut String::new()).map_err(|e| e.to_string())?;

        let (tx, frames) = channel();
        std::thread::spawn(move || {
            while let Some(frame) = read_frame(&mut reader) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        Ok(Connection { writer, frames, next_id: 1 })
    }

    pub fn send(&mut self, channel: u32, kind: u8, payload: &[u8]) {
        let mut out = Vec::with_capacity(HEADER + payload.len());
        out.extend_from_slice(&channel.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        let _ = self.writer.write_all(&out);
    }

    /// One JSON-RPC call; frames for other channels that arrive first are returned.
    pub fn call(&mut self, method: &str, params: Value) -> Result<(Value, Vec<Frame>), String> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(0, DATA, req.to_string().as_bytes());
        let mut early = Vec::new();
        loop {
            let frame = self.frames.recv_timeout(Duration::from_secs(30)).map_err(|e| format!("{method}: {e}"))?;
            if frame.0 != 0 || frame.1 != DATA {
                early.push(frame);
                continue;
            }
            let reply: Value = serde_json::from_slice(&frame.2).map_err(|e| e.to_string())?;
            if reply["id"] != json!(id) {
                continue;
            }
            if let Some(err) = reply.get("error") {
                return Err(format!("{method}: {err}"));
            }
            return Ok((reply["result"].clone(), early));
        }
    }

    pub fn resize(&mut self, channel: u32, cols: u16, rows: u16) {
        let mut size = cols.to_le_bytes().to_vec();
        size.extend(rows.to_le_bytes());
        self.send(channel, RESIZE, &size);
    }
}

fn read_frame(r: &mut impl Read) -> Option<Frame> {
    let mut header = [0u8; HEADER];
    r.read_exact(&mut header).ok()?;
    let channel = u32::from_le_bytes(header[0..4].try_into().ok()?);
    let len = u32::from_le_bytes(header[5..9].try_into().ok()?) as usize;
    if len > MAX_PAYLOAD {
        return None;
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).ok()?;
    Some((channel, header[4], payload))
}

/// Attaches to `name`, starting a shell there first if it does not exist. The
/// shell skips the user's rc files (`-f`): a profile may start other tools.
pub fn attach_or_start(conn: &mut Connection, name: &str, cols: u16, rows: u16) -> Result<(u32, Vec<Frame>), String> {
    let attach = |conn: &mut Connection| {
        conn.call("terminal.attach", json!({"terminal": name, "cols": cols, "rows": rows}))
    };
    let (result, early) = match attach(conn) {
        Ok(ok) => ok,
        Err(_) => {
            let argv = json!(["/bin/zsh", "-f"]);
            conn.call("terminal.run", json!({"argv": argv, "name": name, "env": {"PS1": "sh1ft %~ %# "}}))?;
            attach(conn)?
        }
    };
    let channel = result["channel"].as_u64().ok_or("attach: no channel")? as u32;
    Ok((channel, early))
}
