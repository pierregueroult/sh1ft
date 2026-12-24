//! Pages on the real Chromium: navigation, history, viewport, screenshots, certificates.

mod support;

use serde_json::json;
use sh1ft_browser::BrowserError;
use std::time::{Duration, Instant};
use support::{
    Profile, Server, TlsServer, evaluate, free_port, jpeg_size, lan_ipv4, png_size, start,
};

const TIMEOUT: Duration = Duration::from_secs(10);

#[test]
fn an_alert_during_load_is_dismissed_and_reported() {
    let profile = Profile::new("alert");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let info = browser
            .page()
            .goto(&server.url("/alert.html"), TIMEOUT)
            .await
            .expect("goto");
        assert_eq!(info.dismissed_dialogs, ["Brumelonde"]);
        assert_eq!(info.more_dialogs, 0);
        assert_eq!(info.title, "Brumelonde - alerte");
        let again = browser.page().info().await.expect("info");
        assert!(again.dismissed_dialogs.is_empty(), "reported once");
        let new = browser.page().record().take_new();
        assert_eq!(new.dialogs, 1, "counted in the bug line");
        assert_eq!(browser.page().record().take_new().dialogs, 0);
        browser.close().await;
    });
}

/// What the owner's pane reads, and the owner's own navigations, leave the dismissed dialogs
/// for the agent's next answer.
#[test]
fn the_owner_leaves_the_dialogs_to_the_agent() {
    let profile = Profile::new("alert-owner");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        let owner = sh1ft_browser::Navigation::Goto(server.url("/alert.html"));
        let seen = page
            .navigate_as_owner(&owner, TIMEOUT)
            .await
            .expect("owner goto");
        assert_eq!(seen.title, "Brumelonde - alerte");
        assert!(seen.dismissed_dialogs.is_empty(), "the owner saw the page");
        let shown = page.location().await.expect("location");
        assert_eq!(shown.title, "Brumelonde - alerte");
        assert!(shown.dismissed_dialogs.is_empty());
        let info = page.info().await.expect("info");
        assert_eq!(info.dismissed_dialogs, ["Brumelonde"]);
        browser.close().await;
    });
}

#[test]
fn goto_waits_for_a_late_server() {
    let profile = Profile::new("late");
    smol::block_on(async {
        let browser = start(&profile).await;
        let server = Server::start_after(Duration::from_secs(2));
        let started = Instant::now();
        let info = browser
            .page()
            .goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        assert!(started.elapsed() >= Duration::from_millis(1500));
        assert_eq!(info.title, "Brumelonde");
        assert_eq!(info.url, server.url("/index.html"));
        browser.close().await;
    });
}

#[test]
fn goto_gives_up_after_its_timeout() {
    let profile = Profile::new("refused");
    let url = format!("http://127.0.0.1:{}/index.html", free_port());
    smol::block_on(async {
        let browser = start(&profile).await;
        let started = Instant::now();
        // A refused connection is retried for 30 s, the timeout's floor.
        let result = browser.page().goto(&url, Duration::from_secs(1)).await;
        let elapsed = started.elapsed();
        match result {
            Err(BrowserError::Timeout(what)) => assert!(what.contains(&url), "{what}"),
            other => panic!("{other:?}"),
        }
        assert!(
            (Duration::from_secs(29)..Duration::from_secs(35)).contains(&elapsed),
            "{elapsed:?}"
        );
        browser.close().await;
    });
}

/// A `goto` ends by its budget, its timeout plus the 30 s of retry (what the window gives it),
/// however its time went: here a server that starts listening near the end of the retry,
/// answers 2 s late, then never lets `load` fire. Each step getting a fresh timeout took about
/// 2 s more.
#[test]
fn goto_ends_by_its_budget() {
    const RETRY: Duration = Duration::from_secs(30);
    let profile = Profile::new("budget");
    smol::block_on(async {
        let browser = start(&profile).await;
        let timeout = Duration::from_secs(4);
        let server = Server::start_after(Duration::from_millis(29_400));
        let url = server.url("/late/slow-load.html");
        let started = Instant::now();
        let result = browser.page().goto(&url, timeout).await;
        let elapsed = started.elapsed();
        match result {
            Err(BrowserError::Timeout(what)) => assert!(what.contains(&url), "{what}"),
            other => panic!("{other:?}"),
        }
        let budget = RETRY + timeout;
        assert!(
            elapsed < budget + Duration::from_millis(500),
            "{elapsed:?} for a budget of {budget:?}"
        );
        browser.close().await;
    });
}

#[test]
fn a_page_without_load_times_out_and_the_browser_still_works() {
    let profile = Profile::new("slow");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let url = server.url("/slow-load.html");
        let started = Instant::now();
        match browser.page().goto(&url, Duration::from_secs(2)).await {
            Err(error @ BrowserError::Timeout(_)) => {
                let message = error.to_string();
                assert!(message.contains(&url), "{message}");
                assert!(message.contains("load did not fire"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        let info = browser
            .page()
            .goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("the next goto");
        assert_eq!(info.title, "Brumelonde");
        browser.close().await;
    });
}

#[test]
fn back_and_forward_move_in_history() {
    let profile = Profile::new("history");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("index");
        page.goto(&server.url("/title.html"), TIMEOUT)
            .await
            .expect("title");
        let back = page.go_back(TIMEOUT).await.expect("back");
        assert_eq!(back.url, server.url("/index.html"));
        assert_eq!(back.title, "Brumelonde");
        let forward = page.go_forward(TIMEOUT).await.expect("forward");
        assert_eq!(forward.url, server.url("/title.html"));
        assert_eq!(forward.title, "Brumelonde - Chambres");
        evaluate(&browser, "window.brumelonde = 'avant'").await;
        let reloaded = page.reload(TIMEOUT).await.expect("reload");
        assert_eq!(reloaded.url, server.url("/title.html"));
        assert_eq!(
            evaluate(&browser, "typeof window.brumelonde").await,
            "undefined",
            "a new document after the reload"
        );
        browser.close().await;
    });
}

#[test]
fn back_at_the_start_is_refused() {
    let profile = Profile::new("start");
    smol::block_on(async {
        let browser = start(&profile).await;
        assert_eq!(
            browser.page().go_back(TIMEOUT).await,
            Err(BrowserError::Refused("no previous page".into()))
        );
        assert_eq!(
            browser.page().go_forward(TIMEOUT).await,
            Err(BrowserError::Refused("no next page".into()))
        );
        browser.close().await;
    });
}

#[test]
fn the_viewport_is_1280_by_800_at_scale_2() {
    let profile = Profile::new("viewport");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        assert_eq!(evaluate(&browser, "window.innerWidth").await, 1280);
        assert_eq!(evaluate(&browser, "window.innerHeight").await, 800);
        assert_eq!(evaluate(&browser, "window.devicePixelRatio").await, 2);
        browser.close().await;
    });
}

#[test]
fn resize_changes_the_viewport_not_the_scale() {
    let profile = Profile::new("resize");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        browser.page().resize(390, 844).await.expect("resize");
        assert_eq!(evaluate(&browser, "window.innerWidth").await, 390);
        assert_eq!(evaluate(&browser, "window.innerHeight").await, 844);
        assert_eq!(evaluate(&browser, "window.devicePixelRatio").await, 2);
        browser.close().await;
    });
}

#[test]
fn a_screenshot_is_a_png_at_device_scale() {
    let profile = Profile::new("screenshot");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        let png = browser.page().screenshot(false).await.expect("screenshot");
        assert_eq!(png_size(&png), (2560, 1600));
        browser.close().await;
    });
}

/// The sidebar's thumbnail: a JPEG of what the viewport shows, about 100 px wide whatever the
/// viewport, scrolled or not; the page keeps its size.
#[test]
fn a_thumbnail_is_about_100_px_wide() {
    let profile = Profile::new("thumbnail");
    let server = Server::start();
    let sizes = smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        let mut sizes = Vec::new();
        if page.goto(&server.url("/tall.html"), TIMEOUT).await.is_ok() {
            sizes.push(page.thumbnail(100).await.map(|jpeg| jpeg_size(&jpeg)));
            evaluate(&browser, "window.scrollTo(0, 1200)").await;
            sizes.push(page.thumbnail(100).await.map(|jpeg| jpeg_size(&jpeg)));
            if page.resize(390, 844).await.is_ok() {
                sizes.push(page.thumbnail(100).await.map(|jpeg| jpeg_size(&jpeg)));
            }
            sizes.push(Ok((page.viewport().width, page.viewport().height)));
        }
        // Closed before any check, so a failed one leaves no Chromium behind.
        browser.close().await;
        sizes
    });
    let sizes: Vec<(u32, u32)> = sizes.into_iter().map(|s| s.expect("thumbnail")).collect();
    assert_eq!(sizes, [(100, 63), (100, 63), (100, 216), (390, 844)]);
}

#[test]
fn full_page_is_taller_than_the_viewport() {
    let profile = Profile::new("full");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/tall.html"), TIMEOUT)
            .await
            .expect("goto");
        let full = browser.page().screenshot(true).await.expect("full page");
        assert_eq!(png_size(&full), (2560, 6000));
        let viewport = browser.page().screenshot(false).await.expect("viewport");
        assert_eq!(
            png_size(&viewport),
            (2560, 1600),
            "full page leaves the viewport as it was"
        );
        browser.close().await;
    });
}

#[test]
fn a_self_signed_localhost_loads() {
    let profile = Profile::new("self-signed");
    let tls = TlsServer::start("self-signed");
    smol::block_on(async {
        let browser = start(&profile).await;
        let url = format!("https://localhost:{}/index.html", tls.port());
        let info = browser.page().goto(&url, TIMEOUT).await.expect("goto");
        assert_eq!(info.title, "Brumelonde");
        assert_eq!(info.url, url);
        let url = format!("https://127.0.0.1:{}/index.html", tls.port());
        let info = browser.page().goto(&url, TIMEOUT).await.expect("goto");
        assert_eq!(info.title, "Brumelonde");
        browser.close().await;
    });
}

#[test]
fn a_self_signed_lan_host_is_refused() {
    let profile = Profile::new("lan");
    let tls = TlsServer::start("lan");
    let lan = lan_ipv4();
    std::net::TcpStream::connect((lan, tls.port())).expect("the HTTPS server answers on the LAN");
    smol::block_on(async {
        let browser = start(&profile).await;
        let url = format!("https://{lan}:{}/index.html", tls.port());
        match browser.page().goto(&url, TIMEOUT).await {
            Err(error @ BrowserError::Navigation { .. }) => {
                let message = error.to_string();
                assert!(message.contains("ERR_CERT"), "{message}");
                assert!(message.contains(&url), "{message}");
            }
            other => panic!("{other:?}"),
        }
        browser.close().await;
    });
}

#[test]
fn a_redirect_from_localhost_to_another_host_is_refused() {
    let profile = Profile::new("redirect");
    let server = Server::start();
    let tls = TlsServer::start("redirect");
    let lan = lan_ipv4();
    std::net::TcpStream::connect((lan, tls.port())).expect("the HTTPS server answers on the LAN");
    smol::block_on(async {
        let browser = start(&profile).await;
        let target = format!("https://{lan}:{}/index.html", tls.port());
        let url = format!("http://localhost:{}/redirect?to={target}", server.port());
        match browser.page().goto(&url, TIMEOUT).await {
            Err(error @ BrowserError::Navigation { .. }) => {
                let message = error.to_string();
                assert!(message.contains("ERR_CERT"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let info = browser.page().info().await.expect("info");
        assert_ne!(info.title, "Brumelonde", "the LAN page must not load");
        browser.close().await;
    });
}

/// `Browser.close` goes out before any kill: Chromium shuts down cleanly within the grace and
/// records a normal exit in the profile (a kill leaves "Crashed").
#[test]
fn close_lets_chromium_exit_cleanly() {
    let profile = Profile::new("clean-exit");
    smol::block_on(async {
        let browser = start(&profile).await;
        let started = Instant::now();
        browser.close().await;
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    });
    let preferences =
        std::fs::read_to_string(profile.0.join("Default/Preferences")).expect("Preferences");
    assert!(
        preferences.contains("\"exit_type\":\"Normal\""),
        "no normal exit recorded"
    );
}

#[test]
fn calls_after_close_answer_closed() {
    let profile = Profile::new("closed");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        // A goto whose server never answers: nothing commits, the blank page stays.
        let hang = server.url("/hang");
        let waiting = browser.page().goto(&hang, TIMEOUT);
        // A direct CDP call in flight: a promise that settles only after 10 s.
        let direct = async {
            let reply = browser
                .cdp()
                .call(
                    Some(browser.page().session()),
                    "Runtime.evaluate",
                    json!({
                        "expression": "new Promise(r => setTimeout(r, 10000))",
                        "awaitPromise": true,
                    }),
                )
                .await;
            (reply, Instant::now())
        };
        let closing = async {
            smol::Timer::after(Duration::from_millis(500)).await;
            let started = Instant::now();
            browser.close().await;
            started
        };
        let ((result, (direct, direct_at)), started) =
            smol::future::zip(smol::future::zip(waiting, direct), closing).await;
        assert_eq!(result, Err(BrowserError::Closed));
        assert_eq!(direct, Err(BrowserError::Closed));
        assert!(
            direct_at.duration_since(started) < Duration::from_millis(50),
            "the direct call answered {:?} after close began",
            direct_at.duration_since(started)
        );
        assert!(started.elapsed() < Duration::from_secs(6));
        assert_eq!(
            browser
                .cdp()
                .call(None, "Browser.getVersion", json!({}))
                .await,
            Err(BrowserError::Closed)
        );
        assert_eq!(
            browser
                .page()
                .goto(&server.url("/index.html"), TIMEOUT)
                .await,
            Err(BrowserError::Closed)
        );
        assert_eq!(browser.page().info().await, Err(BrowserError::Closed));
    });
}

/// The colour at (`x`, `y`) of a PNG, decoded by Chromium itself (no image crate here).
async fn colour_at(browser: &sh1ft_browser::Browser, png: &[u8], x: u32, y: u32) -> [u8; 3] {
    let bytes: Vec<String> = png.iter().map(u8::to_string).collect();
    let decode = format!(
        "(async () => {{
            const blob = new Blob([new Uint8Array([{}])], {{ type: 'image/png' }});
            const image = await createImageBitmap(blob);
            const canvas = new OffscreenCanvas(image.width, image.height);
            const context = canvas.getContext('2d');
            context.drawImage(image, 0, 0);
            return [...context.getImageData({x}, {y}, 1, 1).data];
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
        .expect("decode the screenshot");
    let channel = |at: usize| reply["result"]["value"][at].as_u64().expect("a channel") as u8;
    [channel(0), channel(1), channel(2)]
}

/// `block.html`'s block is at its place in a plain screenshot: 200 CSS pixels square at
/// (400, 300), so its middle at (1000, 800) at scale 2. A page drawn at another scale has it
/// elsewhere, while the page still measures its own size.
async fn assert_block_in_place(browser: &sh1ft_browser::Browser, server: &Server) {
    let page = browser.page();
    page.goto(&server.url("/block.html"), TIMEOUT)
        .await
        .expect("goto the block");
    let shot = page.screenshot(false).await.expect("screenshot");
    assert_eq!(png_size(&shot), (2560, 1600));
    let inside = colour_at(browser, &shot, 1000, 800).await;
    let near = inside
        .iter()
        .zip([0x1f, 0x6f, 0x8b])
        .all(|(a, b)| a.abs_diff(b) <= 8);
    assert!(
        near,
        "the block's middle is {inside:?}: the page is drawn at another scale"
    );
}

/// A navigation that commits while a thumbnail is drawn makes Chromium drop the capture
/// unanswered and lose the page's device metrics: the thumbnail ends at once, not at its
/// timeout, and the page keeps its size.
#[test]
fn a_thumbnail_cut_by_a_goto_ends_at_once() {
    let profile = Profile::new("thumbnail-goto");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/app.html"), TIMEOUT)
            .await
            .expect("goto");
        // The goto starts a few milliseconds into the capture.
        for (round, delay) in [1, 5, 10].into_iter().enumerate() {
            let target = if round % 2 == 0 {
                "/solid.html"
            } else {
                "/app.html"
            };
            let navigate = async {
                smol::Timer::after(Duration::from_millis(delay)).await;
                page.goto(&server.url(target), TIMEOUT).await
            };
            let thumbnail = async {
                let started = Instant::now();
                let _ = page.thumbnail(100).await;
                started.elapsed()
            };
            let (navigated, took) = smol::future::zip(navigate, thumbnail).await;
            navigated.expect("goto during the thumbnail");
            // Drawn, or cut short by the navigation: never left to its 2 s timeout.
            assert!(took < Duration::from_secs(1), "round {round}: {took:?}");
        }
        assert_block_in_place(&browser, &server).await;
        browser.close().await;
    });
}

/// A navigation the page starts itself can still commit during a thumbnail: the page's
/// device metrics are sent again after it, so later renders keep the page's size (without
/// that, every render drew the page at the thumbnail's scale in a corner until the browser
/// restarted).
#[test]
fn a_page_navigating_during_a_thumbnail_keeps_its_size() {
    let profile = Profile::new("thumbnail-page-navigation");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        for delay in [5, 20, 40] {
            page.goto(&server.url("/app.html"), TIMEOUT)
                .await
                .expect("goto");
            let leave = format!("setTimeout(() => location.href = '/solid.html', {delay}); 0");
            evaluate(&browser, &leave).await;
            // Thumbnails back to back, so the page's navigation commits during one of them.
            for _ in 0..4 {
                let _ = page.thumbnail(100).await;
            }
        }
        assert_block_in_place(&browser, &server).await;
        browser.close().await;
    });
}

/// A screenshot asked while a thumbnail is drawn waits for it and for the page's metrics to be
/// put back: without that, it could be drawn at the thumbnail's scale in a corner.
#[test]
fn a_screenshot_during_a_thumbnail_shows_the_page_at_its_size() {
    let profile = Profile::new("screenshot-during-thumbnail");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/block.html"), TIMEOUT)
            .await
            .expect("goto the block");
        for delay in [0, 1, 2, 4, 8] {
            let thumbnail = page.thumbnail(100);
            let screenshot = async {
                smol::Timer::after(Duration::from_millis(delay)).await;
                page.screenshot(false).await
            };
            let (thumbnail, shot) = smol::future::zip(thumbnail, screenshot).await;
            thumbnail.expect("thumbnail");
            let shot = shot.expect("screenshot");
            assert_eq!(png_size(&shot), (2560, 1600));
            let inside = colour_at(&browser, &shot, 1000, 800).await;
            let near = inside
                .iter()
                .zip([0x1f, 0x6f, 0x8b])
                .all(|(a, b)| a.abs_diff(b) <= 8);
            assert!(near, "after {delay} ms, the block's middle is {inside:?}");
        }
        browser.close().await;
    });
}
