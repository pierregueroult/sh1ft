//! Targets on the real Chromium: each locator form finds the element Playwright 1.66.1 finds on
//! the same fixture, two matches give its strict-mode message, an element only inside an
//! iframe matches nothing, and a partial snapshot goes through the same path.
//!
//! Each `// Playwright 1.66.1:` comment says what `playwright-core` 1.66.1 gave for
//! `targets.html` (the cross-origin frame on `localhost`), run once by hand in a scratch folder
//! outside the repository: `chromium.launch({ executablePath: <the pinned Chromium>, headless:
//! true })` at 1280 x 800, scale 2, the fixtures served on 127.0.0.1 by a small Node server,
//! each locator evaluated as `page.<locator>.evaluate(e => e.id)` and `.count()`, its selector
//! printed back by the bundle's own `asLocator('javascript', selector)`.

mod support;

use serde_json::json;
use sh1ft_browser::{Browser, BrowserError, Element, inject};
use std::time::{Duration, Instant};
use support::{Profile, Server, start};

const TIMEOUT: Duration = Duration::from_secs(10);
const SHORT: Duration = Duration::from_millis(500);
const HINT: &str = "an element inside an iframe is reached through its reference from snapshot";

async fn open_targets(browser: &Browser, server: &Server) {
    let cross = server.url_on("localhost", "/frames-child.html");
    let url = server.url(&format!("/targets.html?cross={cross}"));
    browser.page().goto(&url, TIMEOUT).await.expect("goto");
}

/// The `id` of the element, read in its own world.
async fn id_of(browser: &Browser, element: &Element) -> String {
    let reply = browser
        .cdp()
        .call(
            Some(&element.session),
            "Runtime.callFunctionOn",
            json!({
                "objectId": element.object,
                "functionDeclaration": "function () { return this.id; }",
                "returnByValue": true,
            }),
        )
        .await
        .expect("the element's id");
    reply["result"]["value"].as_str().expect("an id").to_owned()
}

// Playwright 1.66.1: each of these locators has count 1 and evaluates to the id beside it.
const FOUND: [(&str, &str); 19] = [
    ("getByRole('button', { name: 'Réserver' })", "reserver"),
    ("getByRole('heading', { level: 2 })", "chambres"),
    ("getByRole('checkbox', { checked: true })", "petit-dej"),
    ("getByRole('link', { name: /spa/i })", "lien-spa"),
    ("getByRole('navigation')", "nav"),
    ("getByText('Le spa ouvre')", "horaires"),
    (r"getByText(/9 h\.$/)", "horaires"),
    ("getByText('Suite', { exact: true })", "suite"),
    ("getByLabel('Nom')", "nom"),
    ("getByLabel(\"Date d'arrivée\")", "arrivee"),
    ("getByPlaceholder('Votre nom')", "nom"),
    ("getByAltText('Logo Brumelonde')", "logo"),
    ("getByTitle('Fermer la fenêtre')", "fermer"),
    ("getByTestId('book')", "reserver"),
    ("getByRole('listitem').first()", "double"),
    ("getByRole('listitem').last()", "familiale"),
    ("getByRole('listitem').nth(1)", "suite"),
    ("getByRole('list').locator('.chambre').nth(2)", "familiale"),
    ("#annuler", "annuler"),
];

#[test]
fn each_locator_form_finds_what_playwright_finds() {
    let profile = Profile::new("targets-forms");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        for (locator, id) in FOUND {
            let element = browser
                .page()
                .resolve(locator, TIMEOUT)
                .await
                .unwrap_or_else(|error| panic!("{locator}: {error:?}"));
            assert_eq!(id_of(&browser, &element).await, id, "{locator}");
            assert_eq!(element.label, "element");
            assert_eq!(element.frame_id, browser.page().main_frame_id());
        }
        // Playwright 1.66.1: count 0 (`exact` keeps the case).
        let exact = "getByRole('button', { name: 'réserver', exact: true })";
        assert!(matches!(
            browser.page().resolve(exact, SHORT).await,
            Err(BrowserError::NoMatch { .. })
        ));
        browser.close().await;
    });
}

#[test]
fn as_locator_gives_the_canonical_input_back() {
    let profile = Profile::new("targets-as-locator");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let page = browser.page();
        let injected = inject::instance(page, page.main_frame_id(), TIMEOUT)
            .await
            .expect("the instance");
        // Playwright 1.66.1: `asLocator` gives each canonical form back as it was written.
        for (locator, _) in &FOUND[..FOUND.len() - 1] {
            let canonical = if locator.contains('"') {
                // Playwright 1.66.1: `getByLabel("Date d'arrivée")` -> `getByLabel('Date d\'arrivée')`.
                r"getByLabel('Date d\'arrivée')".to_owned()
            } else {
                (*locator).to_owned()
            };
            let selector = sh1ft_browser::locator::to_selector(locator).expect("a locator");
            let back = inject::as_locator(page, &injected, &selector)
                .await
                .expect("as_locator");
            assert_eq!(back, canonical, "{locator}");
            assert_eq!(
                sh1ft_browser::locator::to_selector(&back).as_deref(),
                Ok(selector.as_str()),
                "{back} reads as the same selector"
            );
        }
        browser.close().await;
    });
}

#[test]
fn two_matches_give_the_strict_mode_message() {
    let profile = Profile::new("targets-strict");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let answer = browser.page().resolve("getByRole('button')", TIMEOUT).await;
        let Err(BrowserError::StrictMode {
            target,
            count,
            detail,
        }) = answer
        else {
            panic!("strict mode expected, got {:?}", answer.map(|e| e.label));
        };
        assert_eq!((target.as_str(), count), ("getByRole('button')", 2));
        // Playwright 1.66.1, from `locator.evaluate`:
        //   strict mode violation: getByRole('button') resolved to 2 elements:
        //       1) <button id="reserver" type="button" data-testid="book" class="primary large">Réserver</button> aka getByTestId('book')
        //       2) <button id="annuler" type="button">Annuler</button> aka getByRole('button', { name: 'Annuler' })
        for line in [
            "strict mode violation: getByRole('button') resolved to 2 elements:",
            "    1) <button id=\"reserver\" type=\"button\" data-testid=\"book\" \
             class=\"primary large\">Réserver</button> aka getByTestId('book')",
            "    2) <button id=\"annuler\" type=\"button\">Annuler</button> aka \
             getByRole('button', { name: 'Annuler' })",
        ] {
            assert!(detail.contains(line), "{line}\nin\n{detail}");
        }
        assert_eq!(
            BrowserError::StrictMode {
                target,
                count,
                detail
            }
            .to_string(),
            "getByRole('button') matches 2 elements"
        );
        browser.close().await;
    });
}

#[test]
fn an_element_only_in_an_iframe_is_no_match_with_the_hint() {
    let profile = Profile::new("targets-iframe");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        // The button is in the cross-origin frame: its snapshot shows it.
        let yaml = browser
            .page()
            .snapshot(None, None, TIMEOUT)
            .await
            .expect("snapshot");
        assert!(yaml.contains("button \"Réserver un soin\""), "{yaml}");
        // Playwright 1.66.1: count 0, the locator times out.
        let locator = "getByRole('button', { name: 'Réserver un soin' })";
        let started = Instant::now();
        let answer = browser
            .page()
            .resolve(locator, Duration::from_secs(1))
            .await;
        assert_eq!(
            answer.map(|element| element.label).err(),
            Some(BrowserError::NoMatch {
                target: locator.into(),
                hint: Some(HINT.into()),
            })
        );
        assert!(
            started.elapsed() >= Duration::from_millis(800),
            "looked for until the timeout: {:?}",
            started.elapsed()
        );
        browser.close().await;
    });
}

/// A look that runs past the deadline still answers that nothing matched, not the command's
/// own timeout: on a page of 200,000 spans each `getByText` look is long, and the second one
/// ends after the deadline.
#[test]
fn a_slow_search_still_says_no_match() {
    let profile = Profile::new("targets-slow");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let spans = support::evaluate(
            &browser,
            "(() => { const all = document.createDocumentFragment(); \
             for (let i = 0; i < 200000; i++) { const span = document.createElement('span'); \
             span.textContent = 'chambre ' + i; all.append(span); } \
             document.body.append(all); return document.querySelectorAll('span').length; })()",
        )
        .await;
        assert!(spans.as_u64() >= Some(200_000), "{spans}");
        // How long one whole look takes: the last span, found on the first look, the fastest
        // of three.
        let mut one_look = TIMEOUT;
        for _ in 0..3 {
            let started = Instant::now();
            let last = browser
                .page()
                .resolve("getByText('chambre 199999', { exact: true })", TIMEOUT)
                .await;
            assert!(last.is_ok());
            one_look = one_look.min(started.elapsed());
        }
        let locator = "getByText('Aucune chambre ici')";
        // One look and the pause fit, the second look ends half a look after the deadline.
        let timeout = one_look * 3 / 2 + Duration::from_millis(100);
        let answer = browser.page().resolve(locator, timeout).await;
        assert_eq!(
            answer.map(|element| element.label).err(),
            Some(BrowserError::NoMatch {
                target: locator.into(),
                hint: Some(HINT.into()),
            }),
            "one look took {one_look:?}"
        );
        browser.close().await;
    });
}

#[test]
fn a_selector_that_appears_later_is_found() {
    let profile = Profile::new("targets-later");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        support::evaluate(
            &browser,
            "setTimeout(() => { const b = document.createElement('button'); \
             b.id = 'tard'; b.textContent = 'Plus tard'; document.body.append(b); }, 300); true",
        )
        .await;
        let element = browser
            .page()
            .resolve("getByRole('button', { name: 'Plus tard' })", TIMEOUT)
            .await
            .expect("found once it appears");
        assert_eq!(id_of(&browser, &element).await, "tard");
        browser.close().await;
    });
}

#[test]
fn a_reference_resolves_in_its_frame_and_goes_stale() {
    let profile = Profile::new("targets-reference");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let page = browser.page();
        let yaml = page.snapshot(None, None, TIMEOUT).await.expect("snapshot");
        let reference = reference_on(&yaml, "button \"Réserver un soin\"");
        assert!(reference.starts_with('f'), "{reference}");
        let element = page.resolve(&reference, TIMEOUT).await.expect("resolve");
        assert_eq!(element.label, reference);
        assert_ne!(element.frame_id, page.main_frame_id());
        assert_ne!(element.session, page.session(), "an out-of-process frame");
        let unknown = page.resolve("e999", TIMEOUT).await.map(|e| e.label);
        assert_eq!(
            unknown,
            Err(BrowserError::StaleRef {
                reference: "e999".into()
            })
        );
        let refused = page.resolve("frameLocator('#cross')", TIMEOUT).await;
        assert!(
            matches!(&refused, Err(BrowserError::Refused(reason)) if reason.contains("getByRole")),
            "{:?}",
            refused.map(|e| e.label)
        );
        let bad_css = page.resolve("button[", TIMEOUT).await.map(|e| e.label);
        assert!(
            matches!(&bad_css, Err(BrowserError::Refused(reason)) if reason.starts_with("button[ is not a selector")),
            "{bad_css:?}"
        );
        browser.close().await;
    });
}

#[test]
fn a_partial_snapshot_by_locator() {
    let profile = Profile::new("targets-partial");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let page = browser.page();
        let part = page
            .snapshot(Some("getByRole('navigation')"), None, TIMEOUT)
            .await
            .expect("partial");
        // Playwright 1.66.1, `getByRole('navigation').ariaSnapshot({ mode: 'ai' })`:
        // - navigation "Principale" [ref=e1]:
        //   - link "Chambres" [ref=e2] [cursor=pointer]:
        //     - /url: "#chambres"
        //   - link "Spa" [ref=e3] [cursor=pointer]:
        //     - /url: "#spa"
        let shape: Vec<String> = part.lines().map(without_refs).collect();
        assert_eq!(
            shape,
            [
                "- navigation \"Principale\":",
                "  - link \"Chambres\" [cursor=pointer]:",
                "    - /url: \"#chambres\"",
                "  - link \"Spa\" [cursor=pointer]:",
                "    - /url: \"#spa\"",
            ],
            "{part}"
        );
        let none = page
            .snapshot(Some("getByRole('banner')"), None, SHORT)
            .await;
        assert_eq!(
            none,
            Err(BrowserError::NoMatch {
                target: "getByRole('banner')".into(),
                hint: Some(HINT.into()),
            })
        );
        let two = page
            .snapshot(Some("getByRole('button')"), None, TIMEOUT)
            .await;
        assert!(
            matches!(&two, Err(BrowserError::StrictMode { count: 2, .. })),
            "{two:?}"
        );
        browser.close().await;
    });
}

/// The page's DOM nodes alive after a garbage collection: a node removed from the document
/// stays alive while a remote object still holds it.
async fn live_nodes(browser: &Browser) -> u64 {
    let session = Some(browser.page().session());
    let cdp = browser.cdp();
    cdp.call(session, "HeapProfiler.collectGarbage", json!({}))
        .await
        .expect("collectGarbage");
    let counters = cdp
        .call(session, "Memory.getDOMCounters", json!({}))
        .await
        .expect("getDOMCounters");
    counters["nodes"].as_u64().expect("nodes")
}

/// Each command's objects are released when it ends, whatever its answer: 60 rounds of an
/// element made, resolved by a selector, read by `eval`, snapshotted, then removed, leave no
/// node alive. Without the release each round keeps its element (and its text) alive.
#[test]
fn many_commands_leave_no_remote_object_behind() {
    let profile = Profile::new("targets-release");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open_targets(&browser, &server).await;
        let page = browser.page();
        let round = |n: u32| {
            let browser = &browser;
            async move {
                support::evaluate(
                    browser,
                    &format!(
                        "(() => {{ const p = document.createElement('p'); p.id = 'jetable'; \
                         p.textContent = 'Chambre {n}'; document.body.append(p); return true; }})()"
                    ),
                )
                .await;
                let page = browser.page();
                drop(page.resolve("#jetable", TIMEOUT).await.expect("resolve"));
                let text = page
                    .eval("el => el.textContent", Some("#jetable"), TIMEOUT)
                    .await;
                assert_eq!(text, Ok(format!("\"Chambre {n}\"")));
                page.snapshot(Some("#jetable"), None, TIMEOUT)
                    .await
                    .expect("partial");
                let missing = page.resolve("#nulle-part", Duration::from_millis(1)).await;
                assert!(missing.is_err());
                support::evaluate(browser, "document.getElementById('jetable').remove(); true")
                    .await;
            }
        };
        round(0).await;
        let before = live_nodes(&browser).await;
        for n in 1..=60 {
            round(n).await;
        }
        // The releases are sent without waiting: one more call orders them before the count.
        page.snapshot(None, None, TIMEOUT).await.expect("snapshot");
        let after = live_nodes(&browser).await;
        assert!(
            after < before + 20,
            "60 rounds left {} nodes alive ({before} -> {after})",
            after.saturating_sub(before)
        );
        browser.close().await;
    });
}

/// The reference on the line that holds `text`.
fn reference_on(yaml: &str, text: &str) -> String {
    let line = yaml
        .lines()
        .find(|line| line.contains(text))
        .unwrap_or_else(|| panic!("{text} in\n{yaml}"));
    let start = line.find("[ref=").expect("a reference") + "[ref=".len();
    let end = start + line[start..].find(']').expect("its end");
    line[start..end].to_owned()
}

/// A snapshot line without its `[ref=...]`.
fn without_refs(line: &str) -> String {
    match line.find(" [ref=") {
        Some(at) => {
            let end = at + line[at..].find(']').expect("its end") + 1;
            format!("{}{}", &line[..at], &line[end..])
        }
        None => line.to_owned(),
    }
}
