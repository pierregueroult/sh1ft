//! `request <n>` on the real Chromium: each kept request with its status or failure, its post
//! data, its headers with the secrets hidden, and its body while Chromium still holds it.
//!
//! Each `// Playwright 1.66.1:` comment says what `playwright-core` 1.66.1 gave for
//! `requests.html` (the cross-origin frame on `localhost`, a port nothing listens on), run once
//! by hand in a scratch folder outside the repository: `chromium.launch({ executablePath: <the
//! pinned Chromium>, headless: true })`, the fixtures served on 127.0.0.1 by a small Node server
//! with the same routes, each request read from `requestfinished` and `requestfailed` through
//! `status()`, `failure()`, `redirectedFrom()`, `postData()`, `allHeaders()` and `text()`.

mod support;

use sh1ft_browser::detail::{Body, RequestDetail, request_detail};
use sh1ft_browser::{Browser, RequestEntry, TaskRecord, Viewport};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{COOKIE, PIXEL, Profile, Server, chromium, free_port, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open_requests(browser: &Browser, server: &Server) -> u16 {
    let refused = free_port();
    let cross = server.url_on("localhost", "/requests.html?child");
    let url = server.url(&format!("/requests.html?refused={refused}&cross={cross}"));
    browser.page().goto(&url, TIMEOUT).await.expect("goto");
    refused
}

/// The kept request whose URL ends with `suffix`, once it has ended or failed.
async fn entry(record: &TaskRecord, suffix: &str) -> RequestEntry {
    let until = Instant::now() + TIMEOUT;
    loop {
        let found = record
            .requests(true)
            .into_iter()
            .rev()
            .find(|entry| entry.url.ends_with(suffix));
        if let Some(entry) = found.filter(|e| e.ended.is_some() || e.failure.is_some()) {
            return entry;
        }
        assert!(Instant::now() < until, "no request to {suffix}");
        smol::Timer::after(Duration::from_millis(50)).await;
    }
}

async fn detail(browser: &Browser, suffix: &str) -> RequestDetail {
    let record = browser.page().record();
    let n = entry(record, suffix).await.n;
    request_detail(record, Some(browser), n, TIMEOUT)
        .await
        .expect("the detail")
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

#[test]
fn a_500_is_a_failed_request() {
    let profile = Profile::new("requests-500");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let detail = detail(&browser, "/status/500").await;
        // Playwright 1.66.1: status 500, no failure, body "status 500".
        assert_eq!(detail.entry.status, Some(500));
        assert_eq!(detail.entry.failure, None);
        assert!(detail.entry.is_bug());
        assert_eq!(detail.body, Body::Text("status 500".into()));
        assert!(
            browser
                .page()
                .record()
                .bug_requests()
                .iter()
                .any(|bug| bug.url.ends_with("/status/500"))
        );
        browser.close().await;
    });
}

#[test]
fn a_refused_connection_is_failed_with_its_reason() {
    let profile = Profile::new("requests-refused");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let refused = open_requests(&browser, &server).await;
        let detail = detail(&browser, &format!("127.0.0.1:{refused}/sante")).await;
        // Playwright 1.66.1: no status, failure "net::ERR_CONNECTION_REFUSED".
        assert_eq!(detail.entry.status, None);
        assert_eq!(
            detail.entry.failure.as_deref(),
            Some("net::ERR_CONNECTION_REFUSED")
        );
        assert!(detail.entry.is_bug());
        assert_eq!(
            detail.body,
            Body::Gone("no response: net::ERR_CONNECTION_REFUSED".into())
        );
        browser.close().await;
    });
}

#[test]
fn a_redirect_is_two_requests() {
    let profile = Profile::new("requests-redirect");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let record = browser.page().record();
        let landed = entry(record, "/status/200").await;
        let hops: Vec<_> = record
            .requests(true)
            .into_iter()
            .filter(|entry| entry.request_id == landed.request_id)
            .collect();
        // Playwright 1.66.1: `/redirect?to=/status/200` with status 302, then `/status/200`
        // with status 200 whose `redirectedFrom()` is the first; the first's body is
        // "unavailable for redirect responses".
        assert_eq!(hops.len(), 2, "{hops:#?}");
        assert!(hops[0].url.ends_with("/redirect?to=/status/200"));
        assert_eq!(hops[0].status, Some(302));
        assert_eq!(hops[1].n, landed.n);
        assert!(hops[0].n < hops[1].n);
        let first = request_detail(record, Some(&browser), hops[0].n, TIMEOUT)
            .await
            .expect("the redirect");
        assert_eq!(
            first.body,
            Body::Gone("a redirect has no body of its own".into())
        );
        let second = request_detail(record, Some(&browser), landed.n, TIMEOUT)
            .await
            .expect("the landing");
        assert_eq!(second.entry.status, Some(200));
        assert_eq!(second.body, Body::Text("status 200".into()));
        browser.close().await;
    });
}

#[test]
fn a_post_body_is_read() {
    let profile = Profile::new("requests-post");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let detail = detail(&browser, "/echo").await;
        // Playwright 1.66.1: POST, post data and body `{"chambre":"Suite","nuits":2}`.
        assert_eq!(detail.entry.method, "POST");
        let sent = r#"{"chambre":"Suite","nuits":2}"#;
        assert_eq!(detail.post_data.as_deref(), Some(sent));
        assert_eq!(detail.body, Body::Text(sent.into()));
        assert_eq!(
            header(&detail.entry.request_headers, "content-type"),
            Some("application/json")
        );
        browser.close().await;
    });
}

#[test]
fn set_cookie_is_hidden() {
    let profile = Profile::new("requests-cookie");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let cookie = detail(&browser, "/cookie").await;
        // Playwright 1.66.1: `allHeaders()['set-cookie']` is the cookie itself; sh1ft says its
        // length only.
        let hidden = format!("<hidden, {} characters>", COOKIE.chars().count());
        assert_eq!(
            header(&cookie.entry.response_headers, "set-cookie"),
            Some(hidden.as_str())
        );
        // A request sent after it carries it: hidden too.
        support::evaluate(&browser, "fetch('/status/201'); true").await;
        let status = detail(&browser, "/status/201").await;
        let sent = "session=brumelonde-7f3a";
        let hidden_sent = format!("<hidden, {} characters>", sent.chars().count());
        assert_eq!(
            header(&status.entry.request_headers, "cookie"),
            Some(hidden_sent.as_str())
        );
        let all = format!("{:?}", [&cookie, &status]);
        assert!(!all.contains("brumelonde-7f3a"), "the secret never shows");
        browser.close().await;
    });
}

#[test]
fn a_request_from_the_cross_origin_iframe_is_kept() {
    let profile = Profile::new("requests-cross");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let detail = detail(&browser, "/status/203").await;
        // Playwright 1.66.1: `http://localhost:<port>/status/203`, status 203, body
        // "status 203".
        assert!(
            detail.entry.url.starts_with("http://localhost:"),
            "{}",
            detail.entry.url
        );
        assert_eq!(detail.entry.status, Some(203));
        assert_ne!(
            detail.entry.session,
            browser.page().session(),
            "kept by the frame's own session"
        );
        assert_eq!(detail.body, Body::Text("status 203".into()));
        browser.close().await;
    });
}

#[test]
fn a_body_after_a_navigation_is_said_gone() {
    let profile = Profile::new("requests-gone");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let record = browser.page().record();
        let n = entry(record, "/echo").await.n;
        let url = server.url("/targets.html");
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        let detail = request_detail(record, Some(&browser), n, TIMEOUT)
            .await
            .expect("still kept");
        // Playwright 1.66.1: "Protocol error (Network.getResponseBody): No resource with given
        // identifier found".
        assert_eq!(
            detail.body,
            Body::Gone("No resource with given identifier found".into())
        );
        assert_eq!(detail.entry.status, Some(200));
        browser.close().await;
    });
}

#[test]
fn a_pending_request_answers_without_waiting() {
    let profile = Profile::new("requests-pending");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        support::evaluate(&browser, "fetch('/never.png'); true").await;
        let record = browser.page().record();
        let until = Instant::now() + TIMEOUT;
        let n = loop {
            let seen = record
                .requests(true)
                .into_iter()
                .find(|entry| entry.url.ends_with("/never.png") && entry.status.is_some());
            if let Some(entry) = seen {
                break entry.n;
            }
            assert!(Instant::now() < until, "no /never.png");
            smol::Timer::after(Duration::from_millis(50)).await;
        };
        let detail = within(
            Duration::from_secs(1),
            request_detail(record, Some(&browser), n, TIMEOUT),
        )
        .await
        .expect("the detail");
        assert_eq!(detail.body, Body::Pending);
        assert_eq!(detail.entry.status, Some(200));
        browser.close().await;
    });
}

/// The detail's two reads share the command's deadline: once it has passed, the request is
/// still answered, its body said gone, at once.
#[test]
fn the_detail_keeps_to_the_command_timeout() {
    let profile = Profile::new("requests-deadline");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        let record = browser.page().record();
        let n = entry(record, "/echo").await.n;
        let started = Instant::now();
        let detail = request_detail(record, Some(&browser), n, Duration::ZERO)
            .await
            .expect("still answered");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(detail.post_data, None);
        let Body::Gone(why) = &detail.body else {
            panic!("{:?}", detail.body);
        };
        assert!(why.contains("Network.getResponseBody"), "{why}");
        browser.close().await;
    });
}

#[test]
fn a_binary_body_keeps_its_bytes() {
    let profile = Profile::new("requests-binary");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_requests(&browser, &server).await;
        support::evaluate(&browser, "fetch('/pixel.png'); true").await;
        let detail = detail(&browser, "/pixel.png").await;
        assert_eq!(detail.body, Body::Binary(PIXEL.to_vec(), "png"));
        browser.close().await;
    });
}

#[test]
fn a_request_is_read_after_the_browser_stopped() {
    let profile = Profile::new("requests-stopped");
    let server = Server::start();
    smol::block_on(async {
        let record = Arc::new(TaskRecord::open(profile.0.join("counters.json")));
        let browser = within(
            Duration::from_secs(30),
            Browser::start(&chromium(), &profile.0, Viewport::DEFAULT, record.clone()),
        )
        .await
        .expect("start");
        open_requests(&browser, &server).await;
        let n = entry(&record, "/cookie").await.n;
        browser.close().await;
        drop(browser);
        let detail = request_detail(&record, None, n, TIMEOUT)
            .await
            .expect("still kept");
        assert_eq!(detail.body, Body::Gone("the browser stopped since".into()));
        assert_eq!(detail.post_data, None);
        assert_eq!(detail.entry.status, Some(200));
        let hidden = format!("<hidden, {} characters>", COOKIE.chars().count());
        assert_eq!(
            header(&detail.entry.response_headers, "set-cookie"),
            Some(hidden.as_str())
        );
    });
}
