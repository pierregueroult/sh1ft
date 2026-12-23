//! `eval` on the real Chromium: the page's main world, any value as text, a throw with its
//! line, an endless loop stopped at the timeout, an element of the cross-origin frame.
//!
//! Each `// Playwright 1.66.1:` comment says what `page.evaluate` (or `locator.evaluate`) of
//! `playwright-core` 1.66.1 gave on `targets.html`, run once by hand in a scratch folder outside
//! the repository: `chromium.launch({ executablePath: <the pinned Chromium>, headless: true })`
//! at 1280 x 800, scale 2, the fixtures served on 127.0.0.1 by a small Node server. Where
//! Playwright fails to bring a value back (a cycle, a BigInt) sh1ft prints it, as the spec says.

mod support;

use sh1ft_browser::{Browser, BrowserError, Control};
use std::time::{Duration, Instant};
use support::{Profile, Server, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open_targets(browser: &Browser, server: &Server) {
    let cross = server.url_on("localhost", "/frames-child.html");
    let url = server.url(&format!("/targets.html?cross={cross}"));
    browser.page().goto(&url, TIMEOUT).await.expect("goto");
}

async fn eval(browser: &Browser, js: &str) -> Result<String, BrowserError> {
    browser.page().eval(js, None, TIMEOUT).await
}

#[test]
fn values_become_text() {
    let profile = Profile::new("eval-values");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let cases = [
            // Playwright 1.66.1: 3.
            ("1 + 2", "3"),
            // Playwright 1.66.1: "Brumelonde - Cibles".
            ("() => document.title", "\"Brumelonde - Cibles\""),
            // Playwright 1.66.1: "prêt".
            (
                "new Promise((resolve) => setTimeout(() => resolve('prêt'), 50))",
                "\"prêt\"",
            ),
            // Playwright 1.66.1: throws "Converting circular structure to JSON".
            (
                "(() => { const a = { nom: 'Suite', nuits: [1, 2] }; a.self = a; return a; })()",
                "{\n  \"nom\": \"Suite\",\n  \"nuits\": [\n    1,\n    2\n  ],\n  \"self\": [Circular]\n}",
            ),
            // Playwright 1.66.1: "ref: <Window>".
            ("window", "[Window]"),
            // Playwright 1.66.1: "ref: <Node>".
            (
                "document.querySelector('#reserver')",
                "<button#reserver.primary.large>",
            ),
            ("document", "<#document>"),
            // Playwright 1.66.1: throws "Do not know how to serialize a BigInt".
            ("12345678901234567890n", "12345678901234567890"),
            ("() => function reserver() {}", "[Function reserver]"),
            ("undefined", "undefined"),
            (
                "[undefined, NaN, null, -0]",
                "[\n  undefined,\n  NaN,\n  null,\n  0\n]",
            ),
            ("({})", "{}"),
            ("new Date(0)", "\"1970-01-01T00:00:00.000Z\""),
            (
                "({ get casse() { throw new Error('non'); }, garde: 1 })",
                "{\n  \"garde\": 1\n}",
            ),
            // A trailing comment cannot swallow the wrapper.
            ("1 + 1 // deux", "2"),
            ("document.querySelectorAll('li').length", "3"),
        ];
        for (js, text) in cases {
            assert_eq!(eval(&browser, js).await.as_deref(), Ok(text), "{js}");
        }
        // The main world: the page's own globals, not the isolated world's.
        support::evaluate(&browser, "window.reservations = 4; true").await;
        assert_eq!(
            eval(&browser, "window.reservations").await.as_deref(),
            Ok("4")
        );
        browser.close().await;
    });
}

#[test]
fn a_throw_says_its_message_and_line() {
    let profile = Profile::new("eval-throw");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        // Playwright 1.66.1: "TypeError: Cannot read properties of null (reading 'x')".
        assert_eq!(
            eval(&browser, "() => {\n  null.x;\n}").await,
            Err(BrowserError::Eval(
                "TypeError: Cannot read properties of null (reading 'x') (line 2)".into()
            ))
        );
        assert_eq!(
            eval(
                &browser,
                "async () => {\n  await 0;\n  throw new Error('refusé');\n}"
            )
            .await,
            Err(BrowserError::Eval("Error: refusé (line 3)".into()))
        );
        assert_eq!(
            eval(&browser, "1 +* 2").await,
            Err(BrowserError::Eval(
                "SyntaxError: Unexpected token '*' (line 1)".into()
            ))
        );
        assert_eq!(
            eval(&browser, "() => { throw 'chaîne'; }").await,
            Err(BrowserError::Eval("chaîne".into()))
        );
        browser.close().await;
    });
}

#[test]
fn an_endless_loop_stops_at_the_timeout() {
    let profile = Profile::new("eval-loop");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let started = Instant::now();
        let answer = browser
            .page()
            .eval("() => { while (true) {} }", None, Duration::from_secs(1))
            .await;
        assert_eq!(answer, Err(BrowserError::Timeout("eval".into())));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        // Playwright 1.66.1: the page answers nothing more until it closes. sh1ft stopped the
        // loop: the next eval answers.
        let next = within(Duration::from_secs(5), eval(&browser, "1 + 1")).await;
        assert_eq!(next.as_deref(), Ok("2"));
        // A promise that never settles is left to the page, which stays free.
        let pending = browser
            .page()
            .eval("new Promise(() => {})", None, Duration::from_millis(500))
            .await;
        assert_eq!(pending, Err(BrowserError::Timeout("eval".into())));
        assert_eq!(eval(&browser, "3").await.as_deref(), Ok("3"));
        browser.close().await;
    });
}

#[test]
fn a_reference_in_the_cross_origin_iframe() {
    let profile = Profile::new("eval-cross");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let page = browser.page();
        let yaml = page.snapshot(None, None, TIMEOUT).await.expect("snapshot");
        let line = yaml
            .lines()
            .find(|line| line.contains("button \"Réserver un soin\""))
            .expect("the frame's button");
        let start = line.find("[ref=").expect("a reference") + "[ref=".len();
        let reference = &line[start..start + line[start..].find(']').expect("its end")];
        // Playwright 1.66.1, through `frameLocator('#cross')`: "Réserver un soin".
        let text = page
            .eval("el => el.textContent", Some(reference), TIMEOUT)
            .await;
        assert_eq!(text.as_deref(), Ok("\"Réserver un soin\""));
        // The frame's main world: its own location, not the page's.
        let origin = page
            .eval(
                "el => el.ownerDocument.location.hostname",
                Some(reference),
                TIMEOUT,
            )
            .await;
        assert_eq!(origin.as_deref(), Ok("\"localhost\""));
        let by_locator = page
            .eval("(el) => el.id", Some("getByTestId('book')"), TIMEOUT)
            .await;
        assert_eq!(by_locator.as_deref(), Ok("\"reserver\""));
        browser.close().await;
    });
}

#[test]
fn eval_is_refused_while_the_owner_has_control() {
    let profile = Profile::new("eval-owner");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        browser.set_control(Control::Owner);
        assert_eq!(
            eval(&browser, "1").await,
            Err(BrowserError::OwnerHasControl)
        );
        // Reading is still allowed.
        assert!(browser.page().snapshot(None, None, TIMEOUT).await.is_ok());
        browser.set_control(Control::Shared);
        assert_eq!(eval(&browser, "1").await.as_deref(), Ok("1"));
        browser.close().await;
    });
}
