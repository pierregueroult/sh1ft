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
