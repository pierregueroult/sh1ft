//! The screencast on the real Chromium: frames flow while acknowledged, stop without acks, and
//! never exceed the pane's size.

mod support;

use serde_json::json;
use sh1ft_browser::{Browser, Frame};
use smol::channel::Receiver;
use std::time::{Duration, Instant};
use support::{Profile, Server, jpeg_size, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);
/// The pane's size in device pixels: half the page's 2560x1600.
const PANE: (u32, u32) = (1280, 800);
/// `solid.html`'s background, as a frame shows it.
const SOLID: [u8; 3] = [0x1f, 0x6f, 0x8b];

/// The colour at the middle of a frame, decoded by Chromium itself (no image crate here).
async fn middle_colour(browser: &Browser, jpeg: &[u8]) -> [u8; 3] {
    let bytes: Vec<String> = jpeg.iter().map(u8::to_string).collect();
    let decode = format!(
        "(async () => {{
            const blob = new Blob([new Uint8Array([{}])], {{ type: 'image/jpeg' }});
            const image = await createImageBitmap(blob);
            const canvas = new OffscreenCanvas(image.width, image.height);
            const context = canvas.getContext('2d');
            context.drawImage(image, 0, 0);
            return [...context.getImageData(image.width >> 1, image.height >> 1, 1, 1).data];
        }})()",
        bytes.join(",")
    );
    let reply = browser
        .cdp()
        .call(
            Some(browser.page().session()),
            "Runtime.evaluate",
            json!({"expression": decode, "awaitPromise": true, "returnByValue": true}),
        )
        .await
        .expect("decode the frame");
    let channel = |at: usize| reply["result"]["value"][at].as_u64().expect("a channel") as u8;
    [channel(0), channel(1), channel(2)]
}

/// The pane's last frame shows `solid.html` whole: its colour (not a blank page, not the old
/// one) and the pane's size (not a capture's smaller render, stretched).
async fn assert_shows_solid(browser: &Browser, last: Option<&Frame>, when: &str) {
    let last = last.unwrap_or_else(|| panic!("{when}: no frame came"));
    let (width, _) = jpeg_size(&last.jpeg);
    assert!(width >= PANE.0 / 2, "{when}: a {width} pixel wide frame");
    let colour = middle_colour(browser, &last.jpeg).await;
    let near = colour.iter().zip(SOLID).all(|(a, b)| a.abs_diff(b) <= 8);
    assert!(
        near,
        "{when}: the pane shows {colour:?}, the page is {SOLID:?}"
    );
}

/// Every frame that arrives within `period`, each acknowledged or not.
async fn collect(
    frames: &Receiver<Frame>,
    period: Duration,
    mut each: impl FnMut(&Frame),
) -> Vec<Frame> {
    let deadline = Instant::now() + period;
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let next = smol::future::or(async { frames.recv().await.ok() }, async {
            smol::Timer::after(left).await;
            None
        })
        .await;
        let Some(frame) = next else {
            break;
        };
        each(&frame);
        seen.push(frame);
    }
    seen
}

#[test]
fn frames_come_while_the_page_moves() {
    let profile = Profile::new("screencast-moves");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let seen = collect(&frames, Duration::from_secs(1), |frame| page.ack(frame.id)).await;
        assert!(seen.len() >= 20, "{} frames in 1 s", seen.len());
        let first = &seen[0];
        assert_eq!((first.page_width, first.page_height), (1280.0, 800.0));
        assert_eq!(first.offset_top, 0.0);
        page.stop_screencast().await;
        assert!(
            within(Duration::from_secs(2), frames.recv()).await.is_err(),
            "the frames end with the screencast"
        );
        browser.close().await;
    });
}

#[test]
fn no_frame_without_an_ack() {
    let profile = Profile::new("screencast-no-ack");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let seen = collect(&frames, Duration::from_secs(1), |_| {}).await;
        // Chromium 159 keeps three frames in flight: measured, every run sends exactly three.
        assert!(
            (1..=3).contains(&seen.len()),
            "{} frames in 1 s without an ack",
            seen.len()
        );
        // A new screencast starts afresh, the unacknowledged frames forgotten.
        page.stop_screencast().await;
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast again");
        let seen = collect(&frames, Duration::from_secs(1), |frame| page.ack(frame.id)).await;
        assert!(
            seen.len() >= 20,
            "{} frames in 1 s after a restart",
            seen.len()
        );
        page.stop_screencast().await;
        browser.close().await;
    });
}

/// A pane that has not painted yet holds Chromium's frames in flight: the page drawn meanwhile
/// still comes once they are acknowledged, even when it never draws again (Chromium drops it
/// without `sendLastFrame`).
#[test]
fn the_page_drawn_while_frames_wait_comes_with_the_acks() {
    let profile = Profile::new("screencast-held");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let held = collect(&frames, Duration::from_secs(1), |_| {}).await;
        // The three frames Chromium sends without an ack: none more can come.
        assert_eq!(held.len(), 3, "the frames in flight before the goto");
        // A static page: drawn once, while every frame in flight waits for its ack.
        page.goto(&server.url("/solid.html"), TIMEOUT)
            .await
            .expect("goto a static page");
        smol::Timer::after(Duration::from_millis(500)).await;
        for frame in &held {
            page.ack(frame.id);
        }
        let after = collect(&frames, Duration::from_secs(2), |frame| page.ack(frame.id)).await;
        assert_shows_solid(&browser, after.last(), "after the acks").await;
        // The last frame comes once: a static page draws nothing more, acked or not.
        assert!(
            after.len() <= 2,
            "{} frames of a static page in 2 s",
            after.len()
        );
        page.stop_screencast().await;
        browser.close().await;
    });
}

/// A thumbnail renders the page at its own small size, and Chromium streams that render as a
/// frame, then about every other time draws nothing more on a static page (measured): the
/// screencast starts again after it, so the pane ends on the page at its own size. Five
/// thumbnails, so the race shows.
#[test]
fn the_pane_ends_on_the_page_after_a_thumbnail() {
    let profile = Profile::new("screencast-thumbnail");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/solid.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        collect(&frames, Duration::from_millis(500), |frame| {
            page.ack(frame.id)
        })
        .await;
        for round in 1..=5 {
            let collecting = collect(&frames, Duration::from_millis(700), |frame| {
                page.ack(frame.id)
            });
            let (seen, thumbnail) = smol::future::zip(collecting, page.thumbnail(240)).await;
            thumbnail.expect("thumbnail");
            let when = format!("thumbnail {round}");
            assert_shows_solid(&browser, seen.last(), &when).await;
        }
        page.stop_screencast().await;
        browser.close().await;
    });
}

/// A screencast started over a running one (the pane's new size) replaces it: Chromium refuses
/// a second start, and the frames the old one left unacknowledged are forgotten.
#[test]
fn a_start_over_a_running_screencast_replaces_it() {
    let profile = Profile::new("screencast-restart");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let seen = collect(&frames, Duration::from_secs(1), |_| {}).await;
        assert!(!seen.is_empty());
        let frames = page
            .start_screencast(PANE.0 / 2, PANE.1 / 2)
            .await
            .expect("screencast at a new size");
        let seen = collect(&frames, Duration::from_secs(1), |frame| page.ack(frame.id)).await;
        assert!(
            seen.len() >= 20,
            "{} frames in 1 s after a restart",
            seen.len()
        );
        page.stop_screencast().await;
        browser.close().await;
    });
}

#[test]
fn frames_respect_the_max_size() {
    let profile = Profile::new("screencast-size");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let frame = within(TIMEOUT, frames.recv()).await.expect("a frame");
        page.ack(frame.id);
        let (width, height) = jpeg_size(&frame.jpeg);
        assert!(width <= PANE.0 && height <= PANE.1, "{width}x{height}");
        assert!(width >= PANE.0 / 2, "{width}x{height}: scaled to the pane");
        page.stop_screencast().await;
        browser.close().await;
    });
}

#[test]
fn closing_the_browser_ends_the_frames_at_once() {
    let profile = Profile::new("screencast-close");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        let ended = async {
            // Unacknowledged frames, then nothing until the end.
            while frames.recv().await.is_ok() {}
            Instant::now()
        };
        let closing = async {
            smol::Timer::after(Duration::from_millis(200)).await;
            let started = Instant::now();
            browser.close().await;
            started
        };
        let (ended, started) =
            within(Duration::from_secs(10), smol::future::zip(ended, closing)).await;
        let late = ended.duration_since(started);
        // Chromium alone takes about 60 to 80 ms to exit and close the pipe (measured).
        assert!(
            late < Duration::from_millis(20),
            "the frames ended {late:?} after close began"
        );
    });
}

/// A restart after a capture that fails (here the page's session is gone) ends the consumer's
/// frames, so the pane starts a stream of its own; a stopped screencast behind a live relay
/// would leave it frozen on the capture's frame.
#[test]
fn a_failed_restart_ends_the_frames() {
    let profile = Profile::new("screencast-failed-restart");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/solid.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        collect(&frames, Duration::from_millis(300), |frame| {
            page.ack(frame.id)
        })
        .await;
        browser
            .cdp()
            .call(
                None,
                "Target.detachFromTarget",
                json!({"sessionId": page.session()}),
            )
            .await
            .expect("detach the page");
        // A full page is drawn at another size, so the screencast starts again after it.
        assert!(page.screenshot(true).await.is_err(), "no page to capture");
        let ended = smol::future::or(
            async {
                while frames.recv().await.is_ok() {}
                true
            },
            async {
                smol::Timer::after(Duration::from_secs(3)).await;
                false
            },
        )
        .await;
        assert!(ended, "the frames go on from a stopped screencast");
        browser.close().await;
    });
}

/// A capture drawn at another size (a full page, a thumbnail's clip) is streamed by Chromium as
/// a frame of its own (measured: a 341x800 frame of the whole 1280x3000 page, then the page
/// again 120 to 200 ms later). The pane keeps its last frame meanwhile: no frame of another
/// size than the page's viewport reaches it.
#[test]
fn a_capture_at_another_size_never_reaches_the_pane() {
    let profile = Profile::new("screencast-capture-hidden");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/tall.html"), TIMEOUT)
            .await
            .expect("goto");
        let frames = page
            .start_screencast(PANE.0, PANE.1)
            .await
            .expect("screencast");
        collect(&frames, Duration::from_millis(500), |frame| {
            page.ack(frame.id)
        })
        .await;
        for round in 1..=3 {
            let collecting = collect(&frames, Duration::from_millis(1000), |frame| {
                page.ack(frame.id)
            });
            let captures = async {
                page.screenshot(true).await.expect("full page");
                page.thumbnail(240).await.expect("thumbnail");
            };
            let (seen, ()) = smol::future::zip(collecting, captures).await;
            assert!(
                !seen.is_empty(),
                "round {round}: the restart sends the page again"
            );
            for frame in &seen {
                let size = (frame.page_width, frame.page_height, jpeg_size(&frame.jpeg));
                assert_eq!(
                    size,
                    (1280., 800., PANE),
                    "round {round}: a frame of another size reached the pane"
                );
            }
        }
        page.stop_screencast().await;
        browser.close().await;
    });
}
