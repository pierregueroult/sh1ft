//! The screencast on the real Chromium: frames flow while acknowledged, stop without acks, and
//! never exceed the pane's size.

mod support;

use sh1ft_browser::Frame;
use smol::channel::Receiver;
use std::time::{Duration, Instant};
use support::{Profile, Server, jpeg_size, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);
/// The pane's size in device pixels: half the page's 2560x1600.
const PANE: (u32, u32) = (1280, 800);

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
