//! `events.subscribe`: a snapshot, then every change, as JSON lines on their own channel.

use std::collections::BTreeMap;

use futures::channel::mpsc;
use serde::Deserialize;
use serde_json::Value;

use crate::wire::{CLOSE, DATA, Frame};
use crate::{Foreground, Status, TerminalInfo};

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SubscribeFilter {
    pub labels: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    /// Every matching terminal; first on a subscription, and again after `Missed`.
    Snapshot(Vec<TerminalInfo>),
    Created(TerminalInfo),
    Status {
        terminal: String,
        status: Option<Status>,
    },
    Title {
        terminal: String,
        title: String,
    },
    Foreground {
        terminal: String,
        foreground: Option<Foreground>,
    },
    Finished {
        terminal: String,
        exit_code: Option<i32>,
    },
    Removed {
        terminal: String,
    },
    Turn {
        terminal: String,
        turn: u64,
    },
    /// A kept terminal lost its program; it stays live and gets a new shell.
    Lost {
        terminal: String,
    },
    /// A kept terminal has its new shell: attach again.
    Restarted(TerminalInfo),
    /// Any other change (`size`, `labels`, `keep`, `doc`, or a type this client does not know).
    Other {
        terminal: Option<String>,
        kind: String,
    },
    /// The subscriber fell behind; a fresh `Snapshot` follows.
    Missed,
    Heartbeat,
    Closed,
}

pub struct EventStream {
    pub events: mpsc::UnboundedReceiver<CoreEvent>,
}

#[derive(Deserialize)]
pub(crate) struct SubscribeReply {
    pub seq: u64,
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
    pub channel: Option<u32>,
}

/// Turns the channel's bytes into events. Lines may be split across frames.
pub(crate) struct EventParser {
    pending: Vec<u8>,
    /// Events at or below this `seq` are stale (covered by the last snapshot).
    floor: u64,
}

impl EventParser {
    pub fn new(seq: u64) -> EventParser {
        EventParser {
            pending: Vec::new(),
            floor: seq,
        }
    }

    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<CoreEvent>) {
        self.pending.extend_from_slice(bytes);
        while let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if let Ok(message) = serde_json::from_slice::<Value>(&line) {
                self.message(&message, out);
            }
        }
    }

    fn message(&mut self, message: &Value, out: &mut Vec<CoreEvent>) {
        let params = &message["params"];
        let seq = params["seq"].as_u64().unwrap_or(0);
        match message["method"].as_str() {
            Some("heartbeat") => out.push(CoreEvent::Heartbeat),
            Some("missed") => {
                self.floor = seq;
                let terminals =
                    serde_json::from_value(params["terminals"].clone()).unwrap_or_default();
                out.push(CoreEvent::Missed);
                out.push(CoreEvent::Snapshot(terminals));
            }
            Some("event") if seq > self.floor => out.push(event(params)),
            _ => {}
        }
    }
}

fn event(params: &Value) -> CoreEvent {
    let kind = params["type"].as_str().unwrap_or_default();
    let terminal = params["terminal"].as_str().map(str::to_owned);
    let data = &params["data"];
    let record = || serde_json::from_value::<TerminalInfo>(data.clone()).ok();
    let Some(t) = terminal.clone() else {
        return CoreEvent::Other {
            terminal,
            kind: kind.to_owned(),
        };
    };
    let parsed = match kind {
        "created" => record().map(CoreEvent::Created),
        "restarted" => record().map(CoreEvent::Restarted),
        "status" => Some(CoreEvent::Status {
            terminal: t,
            status: serde_json::from_value(data["status"].clone())
                .ok()
                .flatten(),
        }),
        "title" => Some(CoreEvent::Title {
            terminal: t,
            title: data["title"].as_str().unwrap_or_default().to_owned(),
        }),
        "foreground" => Some(CoreEvent::Foreground {
            terminal: t,
            foreground: serde_json::from_value(data.clone()).ok().flatten(),
        }),
        "finished" => Some(CoreEvent::Finished {
            terminal: t,
            exit_code: data["exit_code"]
                .as_i64()
                .and_then(|c| i32::try_from(c).ok()),
        }),
        "removed" => Some(CoreEvent::Removed { terminal: t }),
        "turn" => Some(CoreEvent::Turn {
            terminal: t,
            turn: data["turn"].as_u64().unwrap_or_default(),
        }),
        "lost" => Some(CoreEvent::Lost { terminal: t }),
        _ => None,
    };
    parsed.unwrap_or(CoreEvent::Other {
        terminal,
        kind: kind.to_owned(),
    })
}

/// The channel sink: parses, credits what it parsed, forwards events.
pub(crate) fn sink(
    mut parser: EventParser,
    tx: mpsc::UnboundedSender<CoreEvent>,
    credit: impl Fn(&[u8]) + Send + 'static,
) -> impl FnMut(Frame) -> bool + Send + 'static {
    move |frame: Frame| match frame.kind {
        DATA => {
            let mut out = Vec::new();
            parser.feed(&frame.payload, &mut out);
            credit(
                &u32::try_from(frame.payload.len())
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            out.into_iter()
                .all(|event| tx.unbounded_send(event).is_ok())
        }
        CLOSE => {
            let _ = tx.unbounded_send(CoreEvent::Closed);
            false
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(parser: &mut EventParser, chunks: &[&[u8]]) -> Vec<CoreEvent> {
        let mut out = Vec::new();
        for chunk in chunks {
            parser.feed(chunk, &mut out);
        }
        out
    }

    #[test]
    fn lines_split_across_frames_parse_once() {
        let line = br#"{"jsonrpc":"2.0","method":"event","params":{"seq":5,"type":"title","terminal":"t1","data":{"title":"vim"}}}"#;
        let mut parser = EventParser::new(0);
        let (a, b) = line.split_at(40);
        let events = feed_all(&mut parser, &[a, b, b"\n"]);
        assert_eq!(
            events,
            [CoreEvent::Title {
                terminal: "t1".into(),
                title: "vim".into()
            }]
        );
    }

    #[test]
    fn doc_and_unknown_events_are_other() {
        let lines = concat!(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":1,"type":"doc","data":{"name":"x","version":2}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":2,"type":"brand_new","terminal":"t3","data":{}}}"#,
            "\n",
        );
        let events = feed_all(&mut EventParser::new(0), &[lines.as_bytes()]);
        assert_eq!(
            events,
            [
                CoreEvent::Other {
                    terminal: None,
                    kind: "doc".into()
                },
                CoreEvent::Other {
                    terminal: Some("t3".into()),
                    kind: "brand_new".into()
                },
            ]
        );
    }

    #[test]
    fn events_covered_by_a_missed_snapshot_are_dropped() {
        let lines = concat!(
            r#"{"jsonrpc":"2.0","method":"missed","params":{"seq":10,"terminals":[]}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":9,"type":"removed","terminal":"t1","data":{}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":11,"type":"removed","terminal":"t2","data":{}}}"#,
            "\n",
        );
        let events = feed_all(&mut EventParser::new(0), &[lines.as_bytes()]);
        assert_eq!(
            events,
            [
                CoreEvent::Missed,
                CoreEvent::Snapshot(vec![]),
                CoreEvent::Removed {
                    terminal: "t2".into()
                },
            ]
        );
    }
}
