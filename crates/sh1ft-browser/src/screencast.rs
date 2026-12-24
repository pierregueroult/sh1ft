//! Screencast frames: Chromium sends one, waits for its ack, then sends the next. The consumer
//! sees a slot of one frame: a frame replaced before it was read is acknowledged here, so
//! nothing queues and nothing stalls.

use crate::{Cdp, Event, base64};
use serde_json::{Value, json};
use smol::Task;
use smol::channel::{Receiver, Sender};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The gate's settings: JPEG at quality 75, every repaint.
const QUALITY: u32 = 75;
const EVERY_NTH_FRAME: u32 = 1;

/// One screencast frame. Acknowledge it with `Page::ack(id)` once it is painted.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// What the ack carries: Chromium's `sessionId`, the same for every frame of one
    /// screencast in Chromium 159, so an ack counts frames, it does not name one.
    pub id: i64,
    pub jpeg: Vec<u8>,
    /// The page's size in CSS pixels, and how far it is scrolled from the top.
    pub page_width: f64,
    pub page_height: f64,
    pub offset_top: f64,
}

impl Frame {
    /// `None` when the event carries no frame id; a frame whose image is not base64 keeps its
    /// id with an empty `jpeg`, so it is still acknowledged.
    fn from_event(event: &Event) -> Option<Frame> {
        let params = &event.params;
        let metadata = &params["metadata"];
        let number = |key: &str| metadata[key].as_f64().unwrap_or_default();
        Some(Frame {
            id: params["sessionId"].as_i64()?,
            jpeg: params["data"]
                .as_str()
                .and_then(base64::decode)
                .unwrap_or_default(),
            page_width: number("deviceWidth"),
            page_height: number("deviceHeight"),
            offset_top: number("offsetTop"),
        })
    }
}

/// `Page.startScreencast` at the pane's size in device pixels. Chromium drops a frame drawn
/// while three wait for their ack; `sendLastFrame` keeps the last one and sends it with the next
/// ack, or a page that stops drawing (a static page after a navigation) would never reach the
/// pane.
pub(crate) fn start_params(max_width: u32, max_height: u32) -> Value {
    json!({
        "format": "jpeg",
        "quality": QUALITY,
        "maxWidth": max_width,
        "maxHeight": max_height,
        "everyNthFrame": EVERY_NTH_FRAME,
        "sendLastFrame": true,
    })
}

pub(crate) fn ack(cdp: &Cdp, session: &str, frame: i64) {
    cdp.fire(
        Some(session),
        "Page.screencastFrameAck",
        json!({ "sessionId": frame }),
    );
}

/// Turns the raw frames of `source` into `Frame`s in a slot of one, until the relay is dropped,
/// `source` closes, or the consumer drops its receiver: the relay then stops the screencast,
/// leaves the unread frames unacknowledged, and Chromium stops sending.
pub(crate) fn relay(
    cdp: Arc<Cdp>,
    session: String,
    source: Receiver<Event>,
    size: (u32, u32),
) -> (Relay, Receiver<Frame>) {
    cdp.ack_replaced_frames(true);
    let (out, frames) = smol::channel::bounded(1);
    // One receiver for the relay's task and its handle: the consumer's is the only other.
    let slot = Arc::new(frames.clone());
    let held = Arc::new(AtomicBool::new(false));
    let task = smol::spawn(run(cdp, session, source, out, slot.clone(), held.clone()));
    (
        Relay {
            _task: task,
            slot,
            size,
            held,
        },
        frames,
    )
}

/// A running relay. Dropping it ends the consumer's frames at once, the one waiting in the
/// slot included.
pub(crate) struct Relay {
    _task: Task<()>,
    slot: Arc<Receiver<Frame>>,
    /// The `maxWidth` and `maxHeight` its screencast was started at.
    size: (u32, u32),
    /// While set, frames are acknowledged at once and never reach the consumer.
    held: Arc<AtomicBool>,
}

impl Relay {
    /// The size its screencast runs at, while a consumer still reads the frames.
    pub(crate) fn read_at(&self) -> Option<(u32, u32)> {
        (self.slot.receiver_count() > 1).then_some(self.size)
    }

    /// Holds the frames back, each acknowledged at once so Chromium goes on, or lets them
    /// through again: the consumer keeps its last frame meanwhile.
    pub(crate) fn hold(&self, held: bool) {
        self.held.store(held, Ordering::Release);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        // Closed first, so nothing enters once the slot is emptied.
        self.slot.close();
        while self.slot.try_recv().is_ok() {}
    }
}

async fn run(
    cdp: Arc<Cdp>,
    session: String,
    source: Receiver<Event>,
    out: Sender<Frame>,
    slot: Arc<Receiver<Frame>>,
    held: Arc<AtomicBool>,
) {
    while let Ok(event) = source.recv().await {
        let Some(frame) = Frame::from_event(&event) else {
            continue;
        };
        // The relay's own receiver is the only one left: nobody reads any more. Stop the
        // screencast, and the reader's acks for the frames still in flight.
        if out.receiver_count() <= 1 {
            cdp.ack_replaced_frames(false);
            cdp.fire(Some(&session), "Page.stopScreencast", json!({}));
            return;
        }
        if frame.jpeg.is_empty() || held.load(Ordering::Acquire) {
            ack(&cdp, &session, frame.id);
            continue;
        }
        if let Ok(replaced) = slot.try_recv() {
            ack(&cdp, &session, replaced.id);
        }
        // Only this task sends, and the slot was just emptied: never full.
        let _ = out.try_send(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::fake::{connected, within};

    fn frame_event(id: i64) -> Value {
        json!({
            "method": "Page.screencastFrame",
            "params": {
                "data": "SMO0dGVsIEJydW1lbG9uZGU=",
                "sessionId": id,
                "metadata": {"deviceWidth": 1280, "deviceHeight": 800, "offsetTop": 0},
            },
            "sessionId": "S1",
        })
    }

    #[test]
    fn a_replaced_frame_is_acknowledged() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let cdp = Arc::new(cdp);
            let (_relay, frames) = relay(cdp.clone(), "S1".into(), cdp.frames(), (1280, 800));
            peer.send(frame_event(1)).await;
            peer.send(frame_event(2)).await;
            let ack = peer.command().await;
            assert_eq!(ack["method"], "Page.screencastFrameAck");
            assert_eq!(ack["params"], json!({"sessionId": 1}));
            assert_eq!(ack["sessionId"], "S1");
            let second = frames.recv().await.expect("frame");
            assert_eq!(second.id, 2);
            assert_eq!(second.jpeg, "Hôtel Brumelonde".as_bytes());
            assert_eq!((second.page_width, second.page_height), (1280.0, 800.0));
            // Chromium sends the next frame once the first is acknowledged.
            peer.send(frame_event(3)).await;
            assert_eq!(frames.recv().await.expect("frame").id, 3);
        }));
    }

    /// Even the frame waiting in the slot is gone: the consumer sees the end at once.
    #[test]
    fn dropping_the_relay_ends_the_frames() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let cdp = Arc::new(cdp);
            let (relay, frames) = relay(cdp.clone(), "S1".into(), cdp.frames(), (1280, 800));
            peer.send(frame_event(1)).await;
            while frames.is_empty() {
                smol::Timer::after(std::time::Duration::from_millis(1)).await;
            }
            drop(relay);
            assert!(frames.recv().await.is_err());
        }));
    }

    /// Nobody reads: the relay stops the screencast and nothing acknowledges a frame any more,
    /// the reader's own slot included, so Chromium stops sending.
    #[test]
    fn a_dropped_receiver_stops_the_acks() {
        smol::block_on(within(async {
            let (cdp, mut peer) = connected();
            let cdp = Arc::new(cdp);
            let (relay, frames) = relay(cdp.clone(), "S1".into(), cdp.frames(), (1280, 800));
            assert_eq!(relay.read_at(), Some((1280, 800)));
            drop(frames);
            assert_eq!(relay.read_at(), None, "nobody to restart it for");
            // The relay takes the first; the third replaces the second in the reader's slot.
            for id in [1, 2, 3] {
                peer.send(frame_event(id)).await;
                smol::Timer::after(std::time::Duration::from_millis(50)).await;
            }
            let stop = peer.command().await;
            assert_eq!(stop["method"], "Page.stopScreencast");
            assert_eq!(stop["sessionId"], "S1");
            let call = smol::spawn(cdp.call(None, "Browser.getVersion", json!({})));
            let next = peer.command().await;
            assert_eq!(next["method"], "Browser.getVersion", "no ack before it");
            peer.send(json!({"id": next["id"], "result": {}})).await;
            call.await.expect("reply");
        }));
    }
}
