//! Throwaway spike for milestone steps 1, 2, 4, 5 and 6, without any UI:
//! start a shell through herdr-core, attach to its raw stream, feed it into a
//! libghostty-vt terminal, type, resize, then drop the connection and reattach
//! to a fresh terminal to check the screen comes back from the core.
//!
//! Usage: `headless-attach <core socket path>`. The core must already run.

use libghostty_vt::fmt::{Format, Formatter, FormatterOptions};
use libghostty_vt::{Terminal, TerminalOptions};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

// Wire format from repos/herdr-core/crates/herdr-core/src/wire.rs.
const HEADER: usize = 9;
const DATA: u8 = 0;
const CREDIT: u8 = 1;
const CLOSE: u8 = 2;
const RESIZE: u8 = 3;

const TERMINAL_NAME: &str = "sh1ft-spike";
const MARKER: &str = "sh1ft-marker-42";

type Frame = (u32, u8, Vec<u8>);

struct Connection {
    writer: UnixStream,
    frames: Receiver<Frame>,
    next_id: u64,
}

impl Connection {
    fn open(socket: &str) -> Connection {
        let stream = UnixStream::connect(socket).expect("connect to the core socket");
        let mut reader = BufReader::new(stream.try_clone().expect("clone socket"));
        let mut writer = stream;
        writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")
            .expect("send hello");
        let mut hello = String::new();
        reader.read_line(&mut hello).expect("read hello reply");
        println!("hello -> {}", hello.trim());

        let (tx, frames) = channel();
        std::thread::spawn(move || {
            while let Some(frame) = read_frame(&mut reader) {
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        Connection { writer, frames, next_id: 1 }
    }

    fn send(&mut self, channel: u32, kind: u8, payload: &[u8]) {
        let mut out = Vec::with_capacity(HEADER + payload.len());
        out.extend_from_slice(&channel.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        self.writer.write_all(&out).expect("write frame");
    }

    /// Sends a JSON-RPC call on channel 0 and returns its result; frames that
    /// arrive meanwhile on other channels are returned too, in order.
    fn call(&mut self, method: &str, params: Value) -> (Value, Vec<Frame>) {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(0, DATA, req.to_string().as_bytes());
        let mut early = Vec::new();
        loop {
            let frame = self.frames.recv_timeout(Duration::from_secs(30)).expect("reply in time");
            if frame.0 == 0 && frame.1 == DATA {
                let reply: Value = serde_json::from_slice(&frame.2).expect("JSON reply");
                if reply["id"] != json!(id) {
                    continue;
                }
                if let Some(err) = reply.get("error") {
                    panic!("{method} failed: {err}");
                }
                return (reply["result"].clone(), early);
            }
            early.push(frame);
        }
    }

    fn close(self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

fn read_frame(r: &mut impl Read) -> Option<Frame> {
    let mut header = [0u8; HEADER];
    r.read_exact(&mut header).ok()?;
    let channel = u32::from_le_bytes(header[0..4].try_into().ok()?);
    let len = u32::from_le_bytes(header[5..9].try_into().ok()?) as usize;
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).ok()?;
    Some((channel, header[4], payload))
}

/// Feeds stream bytes into the terminal until `quiet` passes with nothing new.
fn pump(conn: &mut Connection, term: &mut Terminal, channel: u32, early: Vec<Frame>, quiet: Duration) -> usize {
    let mut total = 0;
    let mut handle = |conn: &mut Connection, (ch, kind, payload): Frame| {
        if ch != channel {
            return;
        }
        match kind {
            DATA => {
                term.vt_write(&payload);
                total += payload.len();
                conn.send(channel, CREDIT, &(payload.len() as u32).to_le_bytes());
            }
            CLOSE => println!("stream closed: {}", String::from_utf8_lossy(&payload)),
            _ => {}
        }
    };
    for frame in early {
        handle(conn, frame);
    }
    let mut last = Instant::now();
    while last.elapsed() < quiet {
        match conn.frames.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => {
                handle(conn, frame);
                last = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    total
}

fn screen_text(term: &Terminal) -> String {
    let opts = FormatterOptions::new().with_format(Format::Plain).with_trim(true);
    let mut formatter = Formatter::new(term, opts).expect("formatter");
    let bytes = formatter.format_alloc(None).expect("format screen");
    String::from_utf8_lossy(&bytes).into_owned()
}

fn new_terminal(cols: u16, rows: u16) -> Terminal<'static, 'static> {
    Terminal::new(TerminalOptions { cols, rows, max_scrollback: 1000 }).expect("terminal")
}

fn attach(conn: &mut Connection, cols: u16, rows: u16) -> (u32, Vec<Frame>) {
    let params = json!({"terminal": TERMINAL_NAME, "cols": cols, "rows": rows});
    let (result, early) = conn.call("terminal.attach", params);
    let channel = result["channel"].as_u64().expect("attach channel") as u32;
    (channel, early)
}

fn show(title: &str, term: &Terminal) -> String {
    let text = screen_text(term);
    println!(
        "---- {title} ({}x{}, cursor {},{}) ----\n{text}\n----",
        term.cols().unwrap_or(0),
        term.rows().unwrap_or(0),
        term.cursor_x().unwrap_or(0),
        term.cursor_y().unwrap_or(0)
    );
    text
}

fn main() {
    let socket = std::env::args().nth(1).expect("usage: headless-attach <core socket path>");
    let quiet = Duration::from_millis(800);

    // Step 1: start a shell in a new terminal through the core.
    let mut conn = Connection::open(&socket);
    let (run, _) = conn.call(
        "terminal.run",
        json!({"argv": ["/bin/sh"], "name": TERMINAL_NAME, "env": {"PS1": "spike$ "}}),
    );
    println!("terminal.run -> {run}");

    // Step 2: attach and render its output into libghostty-vt.
    let (cols, rows) = (80u16, 24u16);
    let mut term = new_terminal(cols, rows);
    let (channel, early) = attach(&mut conn, cols, rows);
    let first = pump(&mut conn, &mut term, channel, early, quiet);
    println!("first paint: {first} bytes");

    // Step 4: keyboard input as DATA on the stream channel.
    conn.send(channel, DATA, format!("echo {MARKER}\r").as_bytes());
    pump(&mut conn, &mut term, channel, Vec::new(), quiet);
    let before = show("after typing", &term);
    assert!(before.contains(MARKER), "the marker should be on screen");

    // Step 5: resize both the core side and the local terminal.
    let (cols, rows) = (100u16, 30u16);
    let mut size = cols.to_le_bytes().to_vec();
    size.extend(rows.to_le_bytes());
    conn.send(channel, RESIZE, &size);
    term.resize(cols, rows, 8, 16).expect("local resize");
    conn.send(channel, DATA, b"stty size\r");
    pump(&mut conn, &mut term, channel, Vec::new(), quiet);
    let resized = show("after resize", &term);
    assert!(resized.contains("30 100"), "the program should see 30 rows x 100 cols");

    // Step 6: drop the connection, then reattach with a brand new terminal.
    conn.close();
    println!("detached; reconnecting with an empty terminal");
    std::thread::sleep(Duration::from_millis(500));
    let mut conn = Connection::open(&socket);
    let mut term = new_terminal(cols, rows);
    let (channel, early) = attach(&mut conn, cols, rows);
    let repaint = pump(&mut conn, &mut term, channel, early, quiet);
    println!("repaint after reattach: {repaint} bytes");
    let after = show("after reattach", &term);
    assert!(after.contains(MARKER), "the core should repaint the marker");
    assert!(after.contains("30 100"), "the core should repaint the resized output");

    // The session survived the client: it still answers.
    conn.send(channel, DATA, b"echo still-alive\r");
    pump(&mut conn, &mut term, channel, Vec::new(), quiet);
    assert!(show("still alive", &term).contains("still-alive"));

    let (killed, _) = conn.call("terminal.kill", json!({"terminal": TERMINAL_NAME}));
    println!("terminal.kill -> {killed}");
    println!("SPIKE OK");
}
