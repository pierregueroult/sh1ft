//! A terminal attached on a stream channel: first paint, then live output.

use futures::channel::mpsc;
use serde_json::Value;

use crate::Client;
use crate::wire::{AUTOMATIC_INPUT, CLOSE, CREDIT, DATA, FOCUS, Frame, RESIZE};

#[derive(Debug, PartialEq)]
pub enum StreamEvent {
    Data(Vec<u8>),
    /// The core closed the stream; the payload says why (`{"reason":"exited",...}`).
    Closed(Option<Value>),
}

pub struct Stream {
    pub output: mpsc::UnboundedReceiver<StreamEvent>,
    client: Client,
    channel: u32,
    automatic: bool,
}

impl Stream {
    pub(crate) fn open(client: &Client, channel: u32, automatic: bool) -> Stream {
        let (tx, output) = mpsc::unbounded();
        client.register(channel, move |frame: Frame| match frame.kind {
            DATA => tx.unbounded_send(StreamEvent::Data(frame.payload)).is_ok(),
            CLOSE => {
                let reason = serde_json::from_slice(&frame.payload).ok();
                let _ = tx.unbounded_send(StreamEvent::Closed(reason));
                false
            }
            _ => true,
        });
        Stream {
            output,
            client: client.clone(),
            channel,
            automatic,
        }
    }

    pub fn write(&self, bytes: &[u8]) {
        self.send(DATA, bytes);
    }

    /// Terminal-generated replies: kind 6 when the core and the attach both agreed, else DATA.
    pub fn write_automatic(&self, bytes: &[u8]) {
        self.send(
            if self.automatic {
                AUTOMATIC_INPUT
            } else {
                DATA
            },
            bytes,
        );
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let mut size = cols.to_le_bytes().to_vec();
        size.extend(rows.to_le_bytes());
        self.send(RESIZE, &size);
    }

    pub fn focus(&self, focused: bool) {
        self.send(FOCUS, &[u8::from(focused)]);
    }

    /// Gives back credit for `consumed` bytes of output.
    pub fn credit(&self, consumed: usize) {
        let consumed = u32::try_from(consumed).unwrap_or(u32::MAX);
        self.send(CREDIT, &consumed.to_le_bytes());
    }

    /// Detaches. Dropping the stream does the same.
    pub fn close(self) {}

    fn send(&self, kind: u8, payload: &[u8]) {
        // A write on a lost connection shows up as the end of `output`.
        let _ = self.client.write_frame(self.channel, kind, payload);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.client.unregister(self.channel);
        self.send(CLOSE, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_falls_back_to_data() {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let core = crate::client::tests::fake_core(theirs);
        let client = Client::from_stream(ours).unwrap();
        let without = Stream::open(&client, 3, false);
        without.write_automatic(b"r");
        let with = Stream::open(&client, 4, true);
        with.write_automatic(b"r");
        drop((without, with, client));
        let bytes = core.join().unwrap();
        let mut frames = Vec::new();
        let mut rest = bytes.as_slice();
        while let Some(frame) = crate::wire::read_frame(&mut rest).unwrap() {
            frames.push((frame.channel, frame.kind));
        }
        assert!(frames.contains(&(3, DATA)), "{frames:?}");
        assert!(frames.contains(&(4, AUTOMATIC_INPUT)), "{frames:?}");
    }
}
