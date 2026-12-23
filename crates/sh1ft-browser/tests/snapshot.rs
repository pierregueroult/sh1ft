//! The page's snapshot on the real Chromium, against what Playwright 1.66.1 prints for the same
//! fixtures: frames merged, passwords hidden, references kept, stale, never given twice.
//!
//! Each `// Playwright 1.66.1:` comment says what `page.ariaSnapshot({ mode: 'ai' })` of
//! `playwright-core` 1.66.1 (npm tarball sha512 as `vendor/playwright/pin.toml`) printed for the
//! fixture, run once by hand in a scratch folder outside the repository, launched with
//! `chromium.launch({ executablePath: <the pinned Chromium>, headless: true })` at 1280 x 800,
//! scale 2, the fixtures served on 127.0.0.1 by a small Node server.

mod support;

use sh1ft_browser::files::{cut_lines, write_numbered};
use sh1ft_browser::{Browser, BrowserError, MouseButton, OwnerInput, TaskRecord, Viewport};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{Profile, Server, evaluate, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open(browser: &Browser, url: &str) {
    browser.page().goto(url, TIMEOUT).await.expect("goto");
}

async fn snapshot(browser: &Browser, target: Option<&str>) -> String {
    browser
        .page()
        .snapshot(target, None, TIMEOUT)
        .await
        .expect("snapshot")
}

/// The owner's click at the middle of the element `selector` names.
async fn click(browser: &Browser, selector: &str) {
    let rect = evaluate(
        browser,
        &format!(
            "(() => {{ const r = document.querySelector({selector:?}).getBoundingClientRect(); \
             return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
        ),
    )
    .await;
    let (x, y) = (rect[0].as_f64().expect("x"), rect[1].as_f64().expect("y"));
    let button = MouseButton::Left;
    let page = browser.page();
    let down = OwnerInput::MouseDown {
        x,
        y,
        button,
        clicks: 1,
    };
    let up = OwnerInput::MouseUp {
        x,
        y,
        button,
        clicks: 1,
    };
    page.input(down).await.expect("mouse down");
    page.input(up).await.expect("mouse up");
}

/// Reference numbers and the server's port, made the same whoever printed them.
fn normalized(yaml: &str) -> String {
    let mut out = String::with_capacity(yaml.len());
    let mut rest = yaml;
    while let Some(at) = rest.find("[ref=") {
        out.push_str(&rest[..at + "[ref=".len()]);
        rest = &rest[at + "[ref=".len()..];
        let end = rest.find(']').expect("the reference's end");
        let reference = &rest[..end];
        out.push_str(if reference.starts_with('f') {
            "fNeN"
        } else {
            "eN"
        });
        rest = &rest[end..];
    }
    out.push_str(rest);
    let mut text = out;
    for host in ["127.0.0.1:", "localhost:"] {
        let mut from = 0;
        while let Some(at) = text[from..].find(host) {
            let start = from + at + host.len();
            let digits = text[start..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                text.replace_range(start..start + digits, "PORT");
            }
            from = start;
        }
    }
    text.trim_end().to_owned()
}

/// The reference on the line holding `needle`.
fn ref_of_line(yaml: &str, needle: &str) -> String {
    let line = yaml
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle} in {yaml}"));
    let start = line.find("[ref=").expect("a reference") + "[ref=".len();
    let end = start + line[start..].find(']').expect("its end");
    line[start..end].to_owned()
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .expect("fixture")
}

/// The owner types the password in `app.html` and presses "show" before any agent command.
async fn type_and_show(browser: &Browser) {
    click(browser, "#secret").await;
    browser
        .page()
        .input(OwnerInput::Text("Brumelonde-2026".into()))
        .await
        .expect("type");
    click(browser, "#afficher").await;
    assert_eq!(
        evaluate(browser, "document.getElementById('secret').type").await,
        "text"
    );
}

/// Parity case 1.
// Playwright 1.66.1: printed `tests/fixtures/app.snapshot.yml` (the port written `PORT`), the
// passwords in clear: `textbox "Mot de passe" [ref=e12]: Brumelonde-2026` once shown as text,
// `textbox "Code du coffre" [ref=e16]: Vaulnaire-88`, `rowheader "Casier Ombre-5521"`, the
// textboxes in a cell and in a button with their values; `aria-hidden` content kept (its `ai`
// mode shows what is visible), `hidden` and `display: none` buttons left out, the shadow root's
// content in, both iframes merged with their `/baseURI`. A plain `cell` drops a name its content
// repeats, so the password is in the name of the `rowheader`, a cell that keeps it.
#[test]
fn the_app_snapshot_matches_playwright() {
    let profile = Profile::new("snapshot-app");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        type_and_show(&browser).await;
        let yaml = snapshot(&browser, None).await;
        let mut expected = normalized(&fixture("app.snapshot.yml"));
        for (password, characters) in [
            ("Brumelonde-2026", 15),
            ("Vaulnaire-88", 12),
            ("4729-Marnegrise", 15),
            ("Ombre-5521", 10),
            ("Casier-31", 9),
        ] {
            assert!(expected.contains(password), "{password}");
            expected = expected.replace(password, &format!("<hidden, {characters} characters>"));
            assert!(!yaml.contains(password), "{password} shows: {yaml}");
        }
        assert_eq!(normalized(&yaml), expected, "{yaml}");
        assert!(yaml.contains("rowheader \"Casier <hidden, 10 characters>\""));
        browser.close().await;
    });
}

// Playwright 1.66.1: `locator.textContent` on `.controle` failed with
// `strict mode violation: locator('.controle') resolved to 2 elements:`, then
// `<input type="password" class="controle" value="Vaulnaire-88" aria-label="Code du coffre"/>`
// and `<input type="password" class="controle" value="4729-Marnegrise"/>`, values in clear.
#[test]
fn a_strict_mode_message_hides_the_password() {
    let profile = Profile::new("snapshot-strict");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let failed = browser
            .page()
            .snapshot(Some(".controle"), None, TIMEOUT)
            .await;
        let Err(BrowserError::StrictMode {
            ref detail, count, ..
        }) = failed
        else {
            panic!("a strict mode violation expected, got {failed:?}");
        };
        let failed = failed.as_ref().expect_err("strict mode");
        assert_eq!(failed.to_string(), ".controle matches 2 elements");
        assert_eq!(count, 2);
        let message = detail;
        assert!(message.contains("strict mode violation"), "{message}");
        assert!(
            message.contains("value=\"<hidden, 12 characters>\""),
            "{message}"
        );
        assert!(
            message.contains("value=\"<hidden, 15 characters>\""),
            "{message}"
        );
        assert!(!message.contains("Vaulnaire-88"), "{message}");
        assert!(!message.contains("4729-Marnegrise"), "{message}");
        browser.close().await;
    });
}

/// Parity case 2.
// Playwright 1.66.1: a second `ariaSnapshot({ mode: 'ai' })` gives every element the reference
// it had; a partial one (`locator.ariaSnapshot({ mode: 'ai' })`) prints the same references.
#[test]
fn a_reference_survives_a_second_and_a_partial_snapshot() {
    let profile = Profile::new("snapshot-survives");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let first = snapshot(&browser, None).await;
        let heading = ref_of_line(&first, "heading \"Connexion\"");
        let link = ref_of_line(&first, "link \"Soins du spa\"");
        let inside = ref_of_line(&first, "button \"Réserver un soin\"");
        assert!(inside.starts_with('f'), "{first}");
        assert_eq!(snapshot(&browser, None).await, first, "nothing moved");

        let navigation = ref_of_line(&first, "navigation \"Principale\"");
        let part = snapshot(&browser, Some(&navigation)).await;
        assert!(part.starts_with(&format!("- navigation \"Principale\" [ref={navigation}]")));
        assert!(
            part.contains(&format!("link \"Soins du spa\" [ref={link}]")),
            "{part}"
        );
        assert!(!part.contains("Connexion"), "{part}");
        // The partial snapshot left the other references usable, in the iframe too.
        let again = snapshot(&browser, Some(&heading)).await;
        assert_eq!(
            again,
            format!("- heading \"Connexion\" [level=2] [ref={heading}]")
        );
        let button = snapshot(&browser, Some(&inside)).await;
        assert_eq!(
            button,
            format!("- button \"Réserver un soin\" [ref={inside}]")
        );
        // A selector names an element too.
        let by_selector = snapshot(&browser, Some("nav")).await;
        assert_eq!(by_selector, part);
        // A selector that matches nothing is looked for until the timeout.
        let missing = browser
            .page()
            .snapshot(Some("#nulle-part"), None, Duration::from_millis(500))
            .await;
        assert!(
            matches!(
                &missing,
                Err(BrowserError::NoMatch { target, hint: Some(_) }) if target == "#nulle-part"
            ),
            "{missing:?}"
        );
        browser.close().await;
    });
}

// Playwright 1.66.1: after `textContent = 'Spa'` on the heading, the next snapshot prints it
// with a new reference.
#[test]
fn a_renamed_element_gets_a_new_reference() {
    let profile = Profile::new("snapshot-renamed");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let first = snapshot(&browser, None).await;
        let old = ref_of_line(&first, "heading \"Connexion\"");
        evaluate(
            &browser,
            "document.querySelector('main h2').textContent = 'Identification'; true",
        )
        .await;
        let second = snapshot(&browser, None).await;
        let new = ref_of_line(&second, "heading \"Identification\"");
        assert_ne!(new, old);
        assert_eq!(
            browser.page().snapshot(Some(&old), None, TIMEOUT).await,
            Err(BrowserError::StaleRef { reference: old })
        );
        browser.close().await;
    });
}

// Playwright 1.66.1: `aria-ref=<ref>` of a removed element matches nothing.
#[test]
fn a_removed_element_is_stale() {
    let profile = Profile::new("snapshot-removed");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let first = snapshot(&browser, None).await;
        let link = ref_of_line(&first, "link \"Chambres\"");
        evaluate(&browser, "document.querySelector('nav a').remove(); true").await;
        assert_eq!(
            browser.page().snapshot(Some(&link), None, TIMEOUT).await,
            Err(BrowserError::StaleRef { reference: link })
        );
        for unknown in ["e99999", "f77e1"] {
            assert_eq!(
                browser.page().snapshot(Some(unknown), None, TIMEOUT).await,
                Err(BrowserError::StaleRef {
                    reference: unknown.into()
                })
            );
        }
        browser.close().await;
    });
}

// Playwright 1.66.1: after a reload, its numbering starts again at e1, so an old `e5` names
// another element of the new document; sh1ft's never does.
#[test]
fn a_reference_is_stale_after_a_navigation() {
    let profile = Profile::new("snapshot-navigation");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let first = snapshot(&browser, None).await;
        let link = ref_of_line(&first, "link \"Chambres\"");
        browser.page().reload(TIMEOUT).await.expect("reload");
        let second = snapshot(&browser, None).await;
        assert!(!second.contains(&format!("[ref={link}]")), "{second}");
        assert_ne!(ref_of_line(&second, "link \"Chambres\""), link);
        assert_eq!(
            browser.page().snapshot(Some(&link), None, TIMEOUT).await,
            Err(BrowserError::StaleRef { reference: link })
        );
        browser.close().await;
    });
}

/// A browser on `profile` with the task's `record`.
async fn start_on(profile: &Profile, record: &Arc<TaskRecord>) -> Browser {
    let chromium = support::chromium();
    let started = Browser::start(&chromium, &profile.0, Viewport::DEFAULT, record.clone());
    within(Duration::from_secs(30), started)
        .await
        .expect("start")
}

// Playwright 1.66.1: a new browser starts its numbering at e1.
#[test]
fn a_reference_is_stale_after_a_restart() {
    let first_profile = Profile::new("snapshot-restart-1");
    let second_profile = Profile::new("snapshot-restart-2");
    let server = Server::start();
    let record = Arc::new(TaskRecord::open(first_profile.0.join("counters.json")));
    smol::block_on(async {
        let browser = start_on(&first_profile, &record).await;
        open(&browser, &server.url("/app.html")).await;
        let first = snapshot(&browser, None).await;
        let link = ref_of_line(&first, "link \"Chambres\"");
        browser.close().await;

        let browser = start_on(&second_profile, &record).await;
        open(&browser, &server.url("/app.html")).await;
        let second = snapshot(&browser, None).await;
        assert!(!second.contains(&format!("[ref={link}]")), "{second}");
        assert_eq!(
            browser.page().snapshot(Some(&link), None, TIMEOUT).await,
            Err(BrowserError::StaleRef { reference: link })
        );
        browser.close().await;
    });
}

/// Waits until the page's title is `title`.
async fn title_is(browser: &Browser, title: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while evaluate(browser, "document.title").await != title {
        assert!(Instant::now() < deadline, "no title {title}");
        smol::Timer::after(Duration::from_millis(20)).await;
    }
}

// Playwright 1.66.1: `textbox "Code d'entrée" [ref=e4]: Brumelonde-77`.
#[test]
fn a_never_touched_password_in_a_shadow_root_is_hidden() {
    let profile = Profile::new("snapshot-shadow");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/shadow-password.html")).await;
        title_is(&browser, "prêt").await;
        let yaml = snapshot(&browser, None).await;
        assert!(
            yaml.contains("textbox \"Code d'entrée\" [ref=e")
                && yaml.contains("]: <hidden, 13 characters>"),
            "{yaml}"
        );
        assert!(!yaml.contains("Brumelonde-77"), "{yaml}");
        browser.close().await;
    });
}

// Playwright 1.66.1: `textbox "Code d'entrée" [ref=e4]: Brumelonde-77`, shown as text.
#[test]
fn a_shown_password_in_a_later_shadow_root_stays_hidden() {
    let profile = Profile::new("snapshot-shadow-shown");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/shadow-password.html?show=1")).await;
        title_is(&browser, "montré").await;
        assert_eq!(
            evaluate(
                &browser,
                "document.getElementById('hote').shadowRoot.querySelector('input').type"
            )
            .await,
            "text"
        );
        let yaml = snapshot(&browser, None).await;
        assert!(yaml.contains("]: <hidden, 13 characters>"), "{yaml}");
        assert!(!yaml.contains("Brumelonde-77"), "{yaml}");
        browser.close().await;
    });
}

/// Parity case 8.
// Playwright 1.66.1: printed 1,848,737 bytes of YAML for `rows.html`, whole.
#[test]
fn a_huge_page_is_whole_in_the_file() {
    let profile = Profile::new("snapshot-huge");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/rows.html")).await;
        let yaml = snapshot(&browser, None).await;
        let total = yaml.chars().count();
        assert!(total > 40_000, "{total}");
        assert!(yaml.contains("Brumelonde"), "the rows are in");
        let cut = cut_lines(&yaml, 40_000);
        assert!(cut.cut);
        assert_eq!(cut.total, total);
        assert!(cut.text.chars().count() <= 40_000);
        assert!(yaml.starts_with(&format!("{}\n", cut.text)), "whole lines");
        let files = profile.0.join("files");
        std::fs::create_dir(&files).expect("files folder");
        let path = write_numbered(&files, &|n| format!("snapshot-r{n}.yml"), yaml.as_bytes())
            .expect("write");
        assert_eq!(path, files.join("snapshot-r1.yml"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), yaml);
        browser.close().await;
    });
}

// Playwright 1.66.1: waited for the body the page added 1.5 s after it was parsed, then printed
// `- heading "Hôtel Brumelonde & Spa" [level=1] [ref=e2]`.
#[test]
fn a_document_without_body_is_waited_for() {
    let profile = Profile::new("snapshot-no-body");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, "about:blank").await;
        open(&browser, &server.url("/no-body.html")).await;
        assert_eq!(evaluate(&browser, "document.body === null").await, true);
        let started = Instant::now();
        let yaml = snapshot(&browser, None).await;
        assert!(
            yaml.contains("heading \"Hôtel Brumelonde & Spa\""),
            "{yaml}"
        );
        assert!(started.elapsed() < TIMEOUT);
        // Without a body until the end, the snapshot times out.
        open(&browser, "about:blank").await;
        evaluate(&browser, "document.body.remove(); true").await;
        let late = browser
            .page()
            .snapshot(None, None, Duration::from_millis(500))
            .await;
        assert!(matches!(late, Err(BrowserError::Timeout(_))), "{late:?}");
        browser.close().await;
    });
}

/// Review Focus 1: a whole snapshot answers one document, the new one read again if the page
/// navigated meanwhile; a partial one answers its element whole, or `Navigated` (or `NoMatch`
/// once the new document, which has no such element, is the one asked).
// Playwright 1.66.1: five runs printed one document each: the first page four times, the second
// once.
#[test]
fn a_navigation_during_a_snapshot_is_said() {
    let profile = Profile::new("snapshot-navigates");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        for target in [None, Some("#lignes")] {
            for _ in 0..5 {
                open(&browser, &server.url("/navigates.html")).await;
                let started = Instant::now();
                let answer = browser.page().snapshot(target, None, TIMEOUT).await;
                assert!(started.elapsed() < TIMEOUT);
                match answer {
                    Ok(yaml) => {
                        let before = yaml.contains("Chambre 1\"");
                        let after = yaml.contains("Réservations ouvertes.");
                        assert!(before != after, "one document, never a mix: {yaml}");
                        assert!(!before || yaml.contains("Chambre 2000"), "whole: {yaml}");
                        assert!(target.is_none() || before, "{yaml}");
                    }
                    Err(BrowserError::Navigated) => assert!(target.is_some()),
                    Err(BrowserError::NoMatch { .. }) => assert!(target.is_some()),
                    Err(other) => panic!("{other}"),
                }
            }
        }
        browser.close().await;
    });
}

/// `--depth` holds inside iframes too: their nodes sit one level below the iframe's.
// Playwright 1.66.1: with `depth: 1` and `depth: 2`, each iframe at depth 1 still showed its
// frame whole (`- generic [ref=f1e1]:` with its paragraph and button): its server passes
// `depth - 1 - 1`, and its script reads 0 and below as "no limit". With `depth: 3`, the same.
#[test]
fn a_depth_stops_inside_iframes_too() {
    let profile = Profile::new("snapshot-depth");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let at = |depth| browser.page().snapshot(None, Some(depth), TIMEOUT);
        let one = at(1).await.expect("depth 1");
        let iframe = one
            .lines()
            .find(|line| line.starts_with("  - iframe [ref="))
            .expect("an iframe");
        assert!(!iframe.ends_with(':'), "a leaf at the limit: {one}");
        assert!(!one.contains("f1e1"), "{one}");
        let two = at(2).await.expect("depth 2");
        assert!(two.contains("    - /baseURI: http://127.0.0.1:"), "{two}");
        assert!(two.contains("    - generic [ref=f1e1]\n"), "{two}");
        assert!(!two.contains("Réserver un soin"), "{two}");
        let three = at(3).await.expect("depth 3");
        assert!(
            three.contains("      - button \"Réserver un soin\" [ref=f1e3]"),
            "{three}"
        );
        browser.close().await;
    });
}

/// A tree deeper than any value Chromium sends (it answered `CBOR: stack limit exceeded` for
/// this page while the tree was sent by value) and than serde_json reads (128 levels) still
/// comes back whole, in the page and in a frame.
// Playwright 1.66.1: `page.ariaSnapshot({ mode: 'ai' })` on this page timed out after 30 s.
#[test]
fn a_very_deep_page_is_read() {
    let profile = Profile::new("snapshot-deep");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/deep.html")).await;
        let started = Instant::now();
        let yaml = browser
            .page()
            .snapshot(None, None, TIMEOUT)
            .await
            .expect("a deep snapshot");
        assert!(started.elapsed() < TIMEOUT);
        assert!(yaml.contains("Niveau 200"), "{yaml}");
        assert!(yaml.contains("[ref=f1e"), "the frame is merged: {yaml}");
        assert!(yaml.contains("Niveau 150"), "{yaml}");
        browser.close().await;
    });
}

/// An answer saying the object is gone, with no navigation behind it, is the answer: it does not
/// wait for a new document until the timeout.
#[test]
fn an_object_gone_without_a_navigation_is_said_at_once() {
    let profile = Profile::new("snapshot-object-gone");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let page = browser.page();
        let injected = sh1ft_browser::inject::instance(page, page.main_frame_id(), TIMEOUT)
            .await
            .expect("the instance");
        browser
            .cdp()
            .call(
                Some(&injected.session),
                "Runtime.releaseObject",
                serde_json::json!({"objectId": injected.object}),
            )
            .await
            .expect("releaseObject");
        let started = Instant::now();
        let answer = page.snapshot(None, None, TIMEOUT).await;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let Err(BrowserError::Protocol { message, .. }) = &answer else {
            panic!("the browser's error expected, got {answer:?}");
        };
        assert!(
            message.contains("Could not find object with given id"),
            "{message}"
        );
        browser.close().await;
    });
}

/// The references a snapshot holds, by line, as `find` reads them back.
#[test]
fn find_reads_a_real_snapshot() {
    let profile = Profile::new("snapshot-find");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server.url("/app.html")).await;
        let yaml = snapshot(&browser, None).await;
        let found = sh1ft_browser::find::matches(&yaml, "réserver un soin", 50);
        assert_eq!((found.shown, found.more), (2, 0), "{}", found.text);
        assert!(found.text.starts_with("- generic "), "{}", found.text);
        assert!(found.text.contains("  - iframe [ref="), "{}", found.text);
        browser.close().await;
    });
}
