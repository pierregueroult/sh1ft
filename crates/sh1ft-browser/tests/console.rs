//! The console on the real Chromium: what a page says at load, its unhandled rejection, an error
//! in its cross-origin frame, a policy violation, and a flood that the ring drops without
//! slowing the page.
//!
//! Each `// Playwright 1.66.1:` comment says what `playwright-core` 1.66.1 gave for
//! `console.html` (the cross-origin frame on `localhost`), run once by hand in a scratch folder
//! outside the repository: `chromium.launch({ executablePath: <the pinned Chromium>, headless:
//! true })`, the fixtures served on 127.0.0.1 by a small Node server, read from the `console`
//! and `pageerror` events. Playwright's line numbers are 0-based, sh1ft's 1-based.

mod support;

use sh1ft_browser::{Browser, ConsoleEntry, Level};
use std::time::{Duration, Instant};
use support::{Profile, Server, start};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open_console(browser: &Browser, server: &Server) -> String {
    let cross = server.url_on("localhost", "/console.html?child");
    let url = server.url(&format!("/console.html?cross={cross}"));
    browser.page().goto(&url, TIMEOUT).await.expect("goto");
    url
}

/// The kept entries once one holds `text`.
async fn entries_with(browser: &Browser, text: &str) -> Vec<ConsoleEntry> {
    let until = Instant::now() + TIMEOUT;
    loop {
        let entries = browser.page().record().console().entries;
        if entries.iter().any(|entry| entry.text.contains(text)) {
            return entries;
        }
        assert!(Instant::now() < until, "no {text:?} in {entries:#?}");
        smol::Timer::after(Duration::from_millis(50)).await;
    }
}

fn one<'a>(entries: &'a [ConsoleEntry], text: &str) -> &'a ConsoleEntry {
    let found: Vec<_> = entries.iter().filter(|e| e.text.contains(text)).collect();
    assert_eq!(found.len(), 1, "{text:?} once in {entries:#?}");
    found[0]
}

#[test]
fn what_the_page_says_at_load() {
    let profile = Profile::new("console-load");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let url = open_console(&browser, &server).await;
        let entries = entries_with(&browser, "réservation refusée").await;
        // Playwright 1.66.1: console log "Brumelonde: page chargée" at line 14, warning
        // "Brumelonde: plus que 2 chambres" at 15, error "Brumelonde: aucune chambre libre le
        // 24" at 16.
        let log = one(&entries, "Brumelonde: page chargée");
        assert_eq!(log.level, Level::Info);
        assert_eq!(log.source, Some(format!("{url}:15:11")));
        let warning = one(&entries, "Brumelonde: plus que 2 chambres");
        assert_eq!(warning.level, Level::Warning);
        assert_eq!(warning.source, Some(format!("{url}:16:11")));
        let error = one(&entries, "Brumelonde: aucune chambre libre le 24");
        assert_eq!(error.level, Level::Error);
        assert_eq!(error.source, Some(format!("{url}:17:11")));
        // Playwright 1.66.1: pageerror "Brumelonde: réservation refusée".
        let rejection = one(&entries, "Brumelonde: réservation refusée");
        assert_eq!(rejection.level, Level::Error);
        assert!(!rejection.from_network);
        browser.close().await;
    });
}

#[test]
fn an_error_in_the_cross_origin_iframe() {
    let profile = Profile::new("console-cross");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_console(&browser, &server).await;
        let entries = entries_with(&browser, "le cadre a échoué").await;
        // Playwright 1.66.1: pageerror "Brumelonde: le cadre a échoué".
        let thrown = one(&entries, "Brumelonde: le cadre a échoué");
        assert_eq!(thrown.level, Level::Error);
        let source = thrown.source.as_deref().unwrap_or_default();
        assert!(source.starts_with("http://localhost:"), "{source}");
        browser.close().await;
    });
}

#[test]
fn a_policy_violation_is_kept() {
    let profile = Profile::new("console-csp");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_console(&browser, &server).await;
        let entries = entries_with(&browser, "Content Security Policy").await;
        // Playwright 1.66.1: console error "Loading the image 'http://127.0.0.1:<port>/
        // pixel.png' violates the following Content Security Policy directive: "img-src
        // 'none'". The action has been blocked.", at line 0.
        let violation = one(&entries, "Content Security Policy");
        assert_eq!(violation.level, Level::Error);
        let expected = format!(
            "Loading the image '{}' violates the following Content Security Policy directive: \
             \"img-src 'none'\". The action has been blocked.",
            server.url("/pixel.png")
        );
        assert_eq!(violation.text, expected);
        browser.close().await;
    });
}

#[test]
fn a_flood_is_dropped_and_the_page_stays_quick() {
    let profile = Profile::new("console-flood");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_console(&browser, &server).await;
        entries_with(&browser, "le cadre a échoué").await;
        support::evaluate(
            &browser,
            "for (let i = 0; i < 5000; i++) console.log('Brumelonde: message ' + i); \
             document.title = 'Brumelonde - après'; true",
        )
        .await;
        let started = Instant::now();
        let mut title = String::new();
        while started.elapsed() < Duration::from_secs(2) {
            title = browser
                .page()
                .eval("document.title", None, Duration::from_secs(2))
                .await
                .expect("the title");
            if title == "\"Brumelonde - après\"" {
                break;
            }
        }
        assert_eq!(title, "\"Brumelonde - après\"", "read within 2 s");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        entries_with(&browser, "Brumelonde: message 4999").await;
        let console = browser.page().record().console();
        // The ring keeps the newest 1,000 and counts the others.
        assert_eq!(console.entries.len(), 1_000);
        assert!(console.dropped >= 4_000, "dropped {}", console.dropped);
        assert_eq!(console.first, console.dropped);
        let last = console.entries.last().expect("an entry");
        assert_eq!(last.text, "Brumelonde: message 4999");
        browser.close().await;
    });
}
