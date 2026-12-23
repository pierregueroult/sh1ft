//! Playwright's injected script in each frame's `sh1ft` world, on the real Chromium: every call
//! sh1ft makes into it, what the page can and cannot reach, and the reference numbers.

mod support;

use serde_json::{Value, json};
use sh1ft_browser::inject::{self, Injected, Resolved, RootSpec};
use sh1ft_browser::{Browser, BrowserError};
use std::time::{Duration, Instant};
use support::{Profile, Server, evaluate, start};

const TIMEOUT: Duration = Duration::from_secs(10);

async fn open(browser: &Browser, server: &Server, path: &str) {
    browser
        .page()
        .goto(&server.url(path), TIMEOUT)
        .await
        .expect("goto");
}

async fn main_instance(browser: &Browser) -> Injected {
    let page = browser.page();
    inject::instance(page, page.main_frame_id(), TIMEOUT)
        .await
        .expect("the main frame's instance")
}

/// The YAML of a full snapshot of the frame of `injected`.
async fn snapshot(browser: &Browser, injected: &Injected) -> String {
    let page = browser.page();
    let json = inject::aria_snapshot_json(page, injected, RootSpec::Body, None)
        .await
        .expect("aria_snapshot_json")
        .expect("a root");
    inject::render_yaml(
        page,
        injected,
        json["json"].as_str().expect("the tree as text"),
    )
    .await
    .expect("render_yaml")
}

/// The first `[ref=...]` of `yaml`.
fn first_ref(yaml: &str) -> &str {
    let start = yaml.find("[ref=").expect("a reference") + "[ref=".len();
    let end = start + yaml[start..].find(']').expect("the reference's end");
    &yaml[start..end]
}

/// `function` called on the instance in its world, by value.
async fn in_world(browser: &Browser, injected: &Injected, function: &str) -> Value {
    let reply = browser
        .cdp()
        .call(
            Some(&injected.session),
            "Runtime.callFunctionOn",
            json!({
                "functionDeclaration": function,
                "objectId": injected.object,
                "returnByValue": true,
            }),
        )
        .await
        .expect("Runtime.callFunctionOn");
    assert!(reply.get("exceptionDetails").is_none(), "{reply}");
    reply["result"]["value"].clone()
}

/// The pin's test: every function of `inject` answers on the committed script. A renamed method
/// or hook (`renderAriaSnapshotAsYaml`, `lastRef`, `_lastAriaSnapshotForQuery`,
/// `ariaSnapshotJSON`, `querySelector`, `parseSelector`, `checkElementStates`,
/// `utils.asLocator`) fails here.
#[test]
fn every_script_call_works_on_the_pinned_script() {
    let profile = Profile::new("inject-calls");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        let page = browser.page();
        let injected = main_instance(&browser).await;
        assert_eq!(injected.seq, 0, "the main frame is 0");

        let yaml = snapshot(&browser, &injected).await;
        assert!(
            yaml.contains("heading \"Hôtel Brumelonde & Spa\" [level=1] [ref=e"),
            "{yaml}"
        );
        assert!(yaml.contains("Réservations ouvertes."), "{yaml}");

        // A list two levels down: depth 1 shows the list, not its items.
        evaluate(
            &browser,
            "document.body.insertAdjacentHTML('beforeend', '<ul><li>Spa</li><li>Golf</li></ul>'); \
             true",
        )
        .await;
        let shallow = inject::aria_snapshot_json(page, &injected, RootSpec::Body, Some(1))
            .await
            .expect("depth 1")
            .expect("a root");
        let shallow = inject::render_yaml(page, &injected, shallow["json"].as_str().expect("text"))
            .await
            .expect("render");
        assert!(shallow.contains("- list"), "{shallow}");
        assert!(!shallow.contains("listitem"), "{shallow}");
        assert!(snapshot(&browser, &injected).await.contains("listitem"));
        let heading_line = yaml
            .lines()
            .find(|line| line.contains("heading"))
            .expect("the heading's line");
        let reference = first_ref(heading_line).to_owned();
        let highest = inject::highest_ref(page, &injected).await.expect("highest");
        let scope = page.scope();
        assert!(highest >= 1, "{highest}");

        let by_ref = inject::ref_of(page, &injected, &scope, &reference)
            .await
            .expect("ref_of")
            .expect("the reference resolves");
        assert_eq!(
            inject::ref_of(page, &injected, &scope, "e999")
                .await
                .expect("ref_of"),
            None
        );

        let heading = match inject::resolve(page, &injected, &scope, "internal:role=heading", true)
            .await
            .expect("resolve")
        {
            Resolved::One(object) => object,
            other => panic!("one heading expected, got {other:?}"),
        };
        match inject::resolve(page, &injected, &scope, "h1, p", true)
            .await
            .expect("resolve")
        {
            Resolved::Many { count, detail } => {
                assert_eq!(count, 2);
                assert!(detail.contains("strict mode violation"), "{detail}");
            }
            other => panic!("a strict mode violation expected, got {other:?}"),
        }
        assert!(matches!(
            inject::resolve(page, &injected, &scope, "h1, p", false).await,
            Ok(Resolved::One(_))
        ));
        assert_eq!(
            inject::resolve(page, &injected, &scope, "#nothing", true)
                .await
                .expect("resolve"),
            Resolved::None
        );

        // A partial snapshot of the heading the reference names.
        let part = inject::aria_snapshot_json(page, &injected, RootSpec::Element(by_ref), Some(1))
            .await
            .expect("partial")
            .expect("a root");
        let part = inject::render_yaml(page, &injected, part["json"].as_str().expect("text"))
            .await
            .expect("render");
        assert!(
            part.contains("heading \"Hôtel Brumelonde & Spa\""),
            "{part}"
        );
        assert!(!part.contains("Réservations"), "{part}");

        assert_eq!(
            inject::as_locator(page, &injected, "internal:role=heading[name=\"Hôtel\"i]")
                .await
                .expect("as_locator"),
            "getByRole('heading', { name: 'Hôtel' })"
        );
        assert_eq!(
            inject::parse_and_check(page, &injected, "h1 >> text=Spa")
                .await
                .expect("parse"),
            Ok(())
        );
        let refused = inject::parse_and_check(page, &injected, "nowhere=x")
            .await
            .expect("parse");
        assert!(
            refused
                .as_ref()
                .is_err_and(|m| m.contains("Unknown engine")),
            "{refused:?}"
        );

        let states = |states: &'static [&'static str]| {
            inject::element_states(page, &injected, &heading, states, true)
        };
        assert_eq!(states(&["visible", "stable", "enabled"]).await, Ok(Ok(())));
        assert_eq!(states(&["hidden"]).await, Ok(Err("hidden".into())));

        // Renamed, the heading gets a new reference at the next snapshot: the old one is gone.
        evaluate(
            &browser,
            "document.querySelector('h1').textContent = 'Spa'; true",
        )
        .await;
        let renamed = snapshot(&browser, &injected).await;
        assert!(
            !renamed.contains(&format!("[ref={reference}]")),
            "{renamed}"
        );
        assert_eq!(
            inject::ref_of(page, &injected, &scope, &reference)
                .await
                .expect("ref_of"),
            None
        );

        // Removed elements leave the table at the next snapshot.
        evaluate(&browser, "document.querySelector('ul').remove(); true").await;
        snapshot(&browser, &injected).await;
        let table = "function() { const all = [...this.refs.values()]; \
                     return all.length > 0 && all.every((element) => element.isConnected); }";
        assert_eq!(in_world(&browser, &injected, table).await, json!(true));
        browser.close().await;
    });
}

#[test]
fn the_page_cannot_reach_the_instance() {
    let profile = Profile::new("inject-unreachable");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/input.html").await;
        let globals = "Object.getOwnPropertyNames(globalThis).sort().join(' ')";
        let before = evaluate(&browser, globals).await;
        let injected = main_instance(&browser).await;
        evaluate(
            &browser,
            "document.querySelector('#nom').value = 'Brumelonde'; \
             Object.defineProperty(HTMLInputElement.prototype, 'value', \
             { get() { return 'falsifié'; }, configurable: true }); true",
        )
        .await;
        assert_eq!(
            evaluate(&browser, "document.querySelector('#nom').value").await,
            json!("falsifié"),
            "the page's patch holds in its own world"
        );
        let yaml = snapshot(&browser, &injected).await;
        assert!(yaml.contains("Brumelonde"), "{yaml}");
        assert!(!yaml.contains("falsifié"), "{yaml}");
        assert_eq!(
            evaluate(&browser, globals).await,
            before,
            "no global in the page"
        );
        browser.close().await;
    });
}

/// Review focus 2: a page whose policy forbids inline scripts is still read.
#[test]
fn a_strict_csp_page_is_still_read() {
    let profile = Profile::new("inject-csp");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/csp.html").await;
        assert_eq!(
            evaluate(&browser, "document.title").await,
            json!("Brumelonde - CSP"),
            "the policy holds: the inline script did not run"
        );
        let injected = main_instance(&browser).await;
        let yaml = snapshot(&browser, &injected).await;
        assert!(yaml.contains("button \"Réserver une chambre\""), "{yaml}");
        browser.close().await;
    });
}

/// Review focus 2: a page that patches globals and builtins does not reach the script.
#[test]
fn a_hostile_page_is_still_read() {
    let profile = Profile::new("inject-hostile");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/hostile.html").await;
        assert_eq!(evaluate(&browser, "typeof module").await, json!("object"));
        let injected = main_instance(&browser).await;
        let yaml = snapshot(&browser, &injected).await;
        assert!(yaml.contains("button \"Réserver une chambre\""), "{yaml}");
        let reference = first_ref(&yaml).to_owned();
        let page = browser.page();
        let scope = page.scope();
        assert!(
            inject::ref_of(page, &injected, &scope, &reference)
                .await
                .expect("ref_of")
                .is_some()
        );
        browser.close().await;
    });
}

#[test]
fn a_new_document_gets_a_new_instance() {
    let profile = Profile::new("inject-new-document");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        let first = main_instance(&browser).await;
        let again = main_instance(&browser).await;
        assert_eq!(first, again, "the same document keeps its instance");

        open(&browser, &server, "/button.html").await;
        let second = main_instance(&browser).await;
        assert!(second.generation > first.generation);
        assert_ne!(second.object, first.object);
        assert_eq!(second.seq, 0);
        let yaml = snapshot(&browser, &second).await;
        assert!(yaml.contains("button \"Réserver une chambre\""), "{yaml}");
        let page = browser.page();
        assert!(
            inject::highest_ref(page, &first).await.is_err(),
            "the old document's instance is gone"
        );
        browser.close().await;
    });
}

/// A page whose script holds its thread does not hold the command past its timeout.
#[test]
fn a_busy_page_times_out() {
    let profile = Profile::new("inject-busy");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        evaluate(
            &browser,
            "setTimeout(() => { const end = Date.now() + 3000; while (Date.now() < end); }, 0); \
             true",
        )
        .await;
        smol::Timer::after(Duration::from_millis(100)).await;
        let page = browser.page();
        let started = Instant::now();
        let busy = inject::instance(page, page.main_frame_id(), Duration::from_millis(500)).await;
        assert!(matches!(busy, Err(BrowserError::Timeout(_))), "{busy:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        // Once the page is free again, the next command gets its instance.
        main_instance(&browser).await;
        browser.close().await;
    });
}

#[test]
fn references_start_above_the_floor() {
    let profile = Profile::new("inject-floor");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        let page = browser.page();
        page.record().raise(0, 40);
        let injected = main_instance(&browser).await;
        let yaml = snapshot(&browser, &injected).await;
        assert_eq!(first_ref(&yaml), "e41", "{yaml}");
        assert!(inject::highest_ref(page, &injected).await.expect("highest") >= 41);
        browser.close().await;
    });
}

/// An iframe takes the next frame number on its first use and keeps it; its references carry
/// it.
#[test]
fn an_iframe_gets_the_next_frame_number() {
    let profile = Profile::new("inject-iframe");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/frames.html").await;
        let page = browser.page();
        let tree = browser
            .cdp()
            .call(Some(page.session()), "Page.getFrameTree", json!({}))
            .await
            .expect("Page.getFrameTree");
        let child = tree["frameTree"]["childFrames"][0]["frame"]["id"]
            .as_str()
            .expect("the same-origin iframe")
            .to_owned();
        let injected = inject::instance(page, &child, TIMEOUT)
            .await
            .expect("the iframe's instance");
        assert_eq!(injected.seq, 1);
        let yaml = snapshot(&browser, &injected).await;
        assert!(
            yaml.contains("button \"Réserver un soin\" [ref=f1e"),
            "{yaml}"
        );

        main_instance(&browser).await;
        let again = inject::instance(page, &child, TIMEOUT)
            .await
            .expect("again");
        assert_eq!(again.seq, 1, "kept by frame id");

        assert!(matches!(
            inject::instance(page, "no-such-frame", Duration::from_millis(300)).await,
            Err(BrowserError::Timeout(_))
        ));
        browser.close().await;
    });
}

/// Spec "Passwords are hidden": in the `sh1ft` world only, whichever way the script reads it.
#[test]
fn a_password_is_hidden_in_the_world_only() {
    let profile = Profile::new("inject-password");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/password.html").await;
        evaluate(
            &browser,
            "const s = document.querySelector('#secret'); s.value = 'motdepasse'; \
             s.setAttribute('value', 'défaut'); \
             const n = document.querySelector('#nom'); n.value = 'Brumelonde'; true",
        )
        .await;
        let injected = main_instance(&browser).await;
        let read = "function() { const s = document.querySelector('#secret'); \
                    const n = document.querySelector('#nom'); \
                    return [s.value, s.getAttribute('value'), s.attributes.value.value, n.value]; }";
        assert_eq!(
            in_world(&browser, &injected, read).await,
            json!([
                "<hidden, 10 characters>",
                "<hidden, 6 characters>",
                "<hidden, 6 characters>",
                "Brumelonde"
            ])
        );
        let yaml = snapshot(&browser, &injected).await;
        assert!(yaml.contains("<hidden, 10 characters>"), "{yaml}");
        assert!(!yaml.contains("motdepasse"), "{yaml}");

        // Shown as text, or marked by its autocomplete: still hidden.
        evaluate(
            &browser,
            "document.querySelector('#secret').type = 'text'; \
             document.querySelector('#nom').autocomplete = 'one-time-code'; true",
        )
        .await;
        let yaml = snapshot(&browser, &injected).await;
        assert!(!yaml.contains("motdepasse"), "{yaml}");
        assert!(!yaml.contains(": Brumelonde"), "{yaml}");
        assert_eq!(
            evaluate(&browser, "document.querySelector('#secret').value").await,
            json!("motdepasse"),
            "the page reads its own value"
        );

        // A shadow root attached to a host already in the page escapes the watcher: an input
        // there is hidden while it is sensitive now, by its type or by its autocomplete.
        evaluate(
            &browser,
            "const hote = document.createElement('div'); hote.id = 'hote'; \
             document.body.append(hote); true",
        )
        .await;
        evaluate(
            &browser,
            "const racine = document.querySelector('#hote').attachShadow({ mode: 'open' }); \
             racine.innerHTML = '<input type=password><input autocomplete=\"one-time-code\">'; \
             const [code, otp] = racine.querySelectorAll('input'); \
             code.value = 'abc'; otp.value = '123456'; true",
        )
        .await;
        let shadow = "function() { const inputs = document.querySelector('#hote').shadowRoot\
                      .querySelectorAll('input'); \
                      return [__sh1ftSensitive.has(inputs[0]) || __sh1ftSensitive.has(inputs[1]), \
                      inputs[0].value, inputs[1].value]; }";
        assert_eq!(
            in_world(&browser, &injected, shadow).await,
            json!([false, "<hidden, 3 characters>", "<hidden, 6 characters>"])
        );
        browser.close().await;
    });
}

/// Markup alone (no script, so under any CSP) names window properties in every world: an
/// element whose id or name is one of sh1ft's names must not turn the mask off nor break it.
#[test]
fn markup_cannot_turn_the_mask_off() {
    let profile = Profile::new("inject-clobber");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/clobber.html").await;
        evaluate(
            &browser,
            "document.querySelector('#secret').value = 'motdepasse'; true",
        )
        .await;
        let injected = main_instance(&browser).await;
        let read = "function() { const s = document.querySelector('#secret'); \
                    return [typeof globalThis.__sh1ftMasked, s.value, s.getAttribute('value')]; }";
        let seen = in_world(&browser, &injected, read).await;
        assert_eq!(seen[1], json!("<hidden, 10 characters>"), "{seen}");
        let yaml = snapshot(&browser, &injected).await;
        assert!(yaml.contains("<hidden, 10 characters>"), "{yaml}");
        assert!(!yaml.contains("motdepasse"), "{yaml}");
        browser.close().await;
    });
}

/// Two instances in one world share the elements' references: the second never gives a number
/// the first gave, whichever was made first.
#[test]
fn two_instances_in_one_world_never_share_a_reference() {
    let profile = Profile::new("inject-two-instances");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        let page = browser.page();
        let (first, second) = smol::future::zip(
            inject::instance(page, page.main_frame_id(), TIMEOUT),
            inject::instance(page, page.main_frame_id(), TIMEOUT),
        )
        .await;
        let (first, second) = (first.expect("first"), second.expect("second"));
        assert_ne!(first.object, second.object, "two evaluations in one world");
        assert_eq!(first.context, second.context);

        // Read from the answer: asking the instance would settle the world's count itself.
        let before = snapshot(&browser, &first).await;
        let highest = before
            .split("[ref=e")
            .skip(1)
            .filter_map(|rest| rest.split(']').next()?.parse::<u64>().ok())
            .max()
            .expect("references");
        evaluate(
            &browser,
            "document.body.insertAdjacentHTML('beforeend', '<button>Réserver</button>'); true",
        )
        .await;
        let yaml = snapshot(&browser, &second).await;
        let line = yaml
            .lines()
            .find(|line| line.contains("button \"Réserver\""))
            .expect("the new button");
        let number: u64 = first_ref(line)
            .trim_start_matches('e')
            .parse()
            .expect("a number");
        assert!(number > highest, "e{number} again after e{highest}: {yaml}");
        browser.close().await;
    });
}

/// A snapshot that throws once it has numbered elements still settles the world's count: an
/// instance made after it never gives those numbers again. The throw is forced by wrapping the
/// instance's `ariaSnapshotJSON`; no page can make the script throw there.
#[test]
fn a_snapshot_that_throws_still_settles_the_count() {
    let profile = Profile::new("inject-throws");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        open(&browser, &server, "/index.html").await;
        let page = browser.page();
        let injected = main_instance(&browser).await;
        in_world(
            &browser,
            &injected,
            "function() { const injected = this.injected; \
             const original = injected.ariaSnapshotJSON.bind(injected); \
             injected.ariaSnapshotJSON = (...args) => { original(...args); \
             throw new Error('after numbering'); }; return true; }",
        )
        .await;
        let failed = inject::aria_snapshot_json(page, &injected, RootSpec::Body, None).await;
        assert!(
            matches!(&failed, Err(BrowserError::Protocol { message, .. }) if message.contains("after numbering")),
            "{failed:?}"
        );
        // Read from the world itself: asking the instance would settle the count.
        let world = in_world(
            &browser,
            &injected,
            "function() { return Object.getOwnPropertyDescriptor(globalThis, '__sh1ftWorld')\
             .value.highest; }",
        )
        .await;
        assert!(world.as_u64().expect("a number") >= 1, "{world}");
        browser.close().await;
    });
}

/// A main frame that moves to another site, so to another renderer process, gets its world
/// named by the new `uniqueId`, and the instance made there still hides the password.
#[test]
fn a_cross_process_navigation_names_the_new_world() {
    let profile = Profile::new("inject-cross-process");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        open(&browser, &server, "/password.html").await;
        let first = main_instance(&browser).await;
        let world = || {
            page.frame(page.main_frame_id())
                .and_then(|f| f.isolated_unique)
        };
        let before = world().expect("the world's unique id");
        page.goto(&server.url_on("localhost", "/password.html"), TIMEOUT)
            .await
            .expect("goto localhost");
        evaluate(
            &browser,
            "document.querySelector('#secret').value = 'motdepasse'; true",
        )
        .await;
        let second = main_instance(&browser).await;
        assert!(second.generation > first.generation);
        let after = world().expect("the new world's unique id");
        assert_ne!(after, before);
        let read = "function() { return [location.hostname, \
                    document.querySelector('#secret').value]; }";
        assert_eq!(
            in_world(&browser, &second, read).await,
            json!(["localhost", "<hidden, 10 characters>"])
        );
        browser.close().await;
    });
}

/// Chromium 159's answer to an evaluation in a world destroyed since, in the same process and
/// after a cross-process navigation: `snapshot.rs` counts it among the answers saying the
/// document is gone.
#[test]
fn a_destroyed_world_is_not_found() {
    let profile = Profile::new("inject-world-not-found");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        open(&browser, &server, "/password.html").await;
        main_instance(&browser).await;
        let main = page.frame(page.main_frame_id()).expect("the main frame");
        let old = main.isolated_unique.expect("the world's unique id");
        let in_old_world = || {
            browser.cdp().call(
                Some(&main.session),
                "Runtime.evaluate",
                json!({"expression": "1", "uniqueContextId": old}),
            )
        };
        assert!(in_old_world().await.is_ok(), "the world is there");
        open(&browser, &server, "/button.html").await;
        let same_process = in_old_world().await;
        page.goto(&server.url_on("localhost", "/button.html"), TIMEOUT)
            .await
            .expect("goto localhost");
        let cross_process = in_old_world().await;
        for answer in [same_process, cross_process] {
            assert_eq!(
                answer,
                Err(BrowserError::Protocol {
                    code: -32602,
                    message: "uniqueContextId not found".into(),
                })
            );
        }
        browser.close().await;
    });
}
