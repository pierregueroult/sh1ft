//! The sessions a task's page opens, on the real Chromium: workers resumed, cross-origin iframes
//! installed, page events recorded, the password watcher, and certificate errors in iframes.

mod support;

use serde_json::{Value, json};
use sh1ft_browser::{Browser, Event, FrameInfo, MouseButton, OwnerInput, Recorder};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use support::{Profile, Server, TlsServer, evaluate, start, start_recording};

const TIMEOUT: Duration = Duration::from_secs(10);
/// How long an iframe may take to load once its page has.
const FRAME_LIMIT: Duration = Duration::from_secs(10);
/// The title of `frames-child.html`.
const CHILD_TITLE: &str = "Brumelonde - Cadre";

/// Every recorded event, in the reader's order.
#[derive(Default)]
struct Seen(Mutex<Vec<Event>>);

impl Seen {
    fn events(&self) -> MutexGuard<'_, Vec<Event>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Recorder for Seen {
    fn record(&self, event: &Event) {
        self.events().push(event.clone());
    }
}

/// Polls `found` every 20 ms until it gives something, for up to `limit`.
async fn until<T>(what: &str, limit: Duration, mut found: impl AsyncFnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = found().await {
            return value;
        }
        assert!(Instant::now() < deadline, "no {what} within {limit:?}");
        smol::Timer::after(Duration::from_millis(20)).await;
    }
}

/// `expression` in `session`, in `context` when given; `None` when the call or the expression
/// failed (a context that went away meanwhile).
async fn try_evaluate(
    browser: &Browser,
    session: &str,
    context: Option<i64>,
    expression: &str,
) -> Option<Value> {
    let mut params = json!({"expression": expression, "returnByValue": true, "awaitPromise": true});
    if let Some(context) = context {
        params["contextId"] = json!(context);
    }
    let reply = browser
        .cdp()
        .call(Some(session), "Runtime.evaluate", params)
        .await
        .ok()?;
    if reply.get("exceptionDetails").is_some() {
        return None;
    }
    Some(reply["result"]["value"].clone())
}

/// The value of `expression` in the main frame's `sh1ft` world.
async fn in_world(browser: &Browser, expression: &str) -> Value {
    let page = browser.page();
    let world = page.frames().main().and_then(|main| main.isolated);
    let world = world.expect("the main frame's sh1ft world");
    try_evaluate(browser, page.session(), Some(world), expression)
        .await
        .unwrap_or_else(|| panic!("{expression} failed in the sh1ft world"))
}

/// The frame the registry holds for `frame`.
fn frame(browser: &Browser, frame: &str) -> Option<FrameInfo> {
    browser.page().frames().by_frame(frame).cloned()
}

/// The ids of the iframe targets showing `url`.
async fn iframe_targets(browser: &Browser, url: &str) -> Vec<String> {
    let targets = browser
        .cdp()
        .call(None, "Target.getTargets", json!({}))
        .await
        .expect("Target.getTargets");
    targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "iframe" && t["url"] == url)
        .filter_map(|t| t["targetId"].as_str().map(str::to_owned))
        .collect()
}

/// The out-of-process iframe showing `url`, not one of `old`, once it has loaded with
/// `CHILD_TITLE` and the registry knows it.
async fn loaded_iframe(browser: &Browser, url: &str, old: &HashSet<String>) -> FrameInfo {
    let expected = json!(format!("{url} {CHILD_TITLE}"));
    until("the loaded iframe", FRAME_LIMIT, async || {
        for target in iframe_targets(browser, url).await {
            if old.contains(&target) {
                continue;
            }
            let Some(found) = frame(browser, &target) else {
                continue;
            };
            let read = try_evaluate(
                browser,
                &found.session,
                found.default,
                "location.href + ' ' + document.title",
            )
            .await;
            if read.as_ref() == Some(&expected) {
                return Some(found);
            }
        }
        None
    })
    .await
}

async fn click(browser: &Browser, x: f64, y: f64) {
    let page = browser.page();
    for down in [true, false] {
        let input = if down {
            OwnerInput::MouseDown {
                x,
                y,
                button: MouseButton::Left,
                clicks: 1,
            }
        } else {
            OwnerInput::MouseUp {
                x,
                y,
                button: MouseButton::Left,
                clicks: 1,
            }
        };
        page.input(input).await.expect("click");
    }
}

/// Parity case 9: a worker waits for the debugger until the pump resumes it.
#[test]
fn a_dedicated_worker_runs() {
    let profile = Profile::new("sessions-worker");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/worker.html"), TIMEOUT)
            .await
            .expect("goto");
        let expected = json!("Brumelonde - réponse du worker");
        until("the worker's answer", Duration::from_secs(2), async || {
            (evaluate(&browser, "document.title").await == expected).then_some(())
        })
        .await;
        browser.close().await;
    });
}

#[test]
fn a_cross_origin_iframe_is_installed() {
    let profile = Profile::new("sessions-iframe");
    let server = Server::start();
    smol::block_on(async {
        let seen = Arc::new(Seen::default());
        let browser = start_recording(&profile, seen.clone()).await;
        let cross = server.url_on("localhost", "/frames-child.html");
        let url = server.url(&format!("/frames.html?same=0&cross={cross}"));
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        let iframe = loaded_iframe(&browser, &cross, &HashSet::new()).await;
        assert_ne!(iframe.session, browser.page().session());

        let world = until("the iframe's sh1ft world", FRAME_LIMIT, async || {
            frame(&browser, &iframe.frame_id).and_then(|f| f.isolated)
        })
        .await;
        let watcher = try_evaluate(
            &browser,
            &iframe.session,
            Some(world),
            "typeof __sh1ftSensitive",
        )
        .await;
        assert_eq!(watcher, Some(json!("object")), "the watcher runs there");

        let fetched = try_evaluate(
            &browser,
            &iframe.session,
            iframe.default,
            "fetch('/index.html').then(r => r.status)",
        )
        .await;
        assert_eq!(fetched, Some(json!(200)));
        let index = server.url_on("localhost", "/index.html");
        until("the iframe's request", FRAME_LIMIT, async || {
            seen.events()
                .iter()
                .any(|e| {
                    e.method == "Network.requestWillBeSent"
                        && e.session.as_deref() == Some(iframe.session.as_str())
                        && e.params["request"]["url"] == index.as_str()
                })
                .then_some(())
        })
        .await;
        browser.close().await;
    });
}

#[test]
fn the_watcher_remembers_a_shown_password() {
    let profile = Profile::new("sessions-watcher");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/password.html"), TIMEOUT)
            .await
            .expect("goto");
        click(&browser, 300.0, 120.0).await;
        browser
            .page()
            .input(OwnerInput::Text("Brumelonde-2026".into()))
            .await
            .expect("type");
        assert_eq!(
            evaluate(&browser, "document.getElementById('secret').value").await,
            "Brumelonde-2026"
        );
        // "Show password", then inputs added later: one turned to text in the task that added
        // it, one in an open shadow root turned to text a moment after.
        evaluate(
            &browser,
            "(async () => { \
             document.getElementById('secret').type = 'text'; \
             const late = document.createElement('input'); \
             late.id = 'late'; late.type = 'password'; \
             document.body.append(late); late.type = 'text'; \
             const host = document.createElement('div'); host.id = 'hote'; \
             host.attachShadow({mode: 'open'}).innerHTML = '<input type=\"password\">'; \
             document.body.append(host); \
             await new Promise(r => setTimeout(r, 50)); \
             host.shadowRoot.querySelector('input').type = 'text'; \
             await new Promise(r => setTimeout(r, 50)); })()",
        )
        .await;
        let sensitive = in_world(
            &browser,
            "['secret', 'late', 'nom'].map(id => __sh1ftSensitive.has(document.getElementById(id)))\
             .concat(__sh1ftSensitive.has(document.getElementById('hote').shadowRoot.querySelector('input')))",
        )
        .await;
        assert_eq!(sensitive, json!([true, true, false, true]));
        browser.close().await;
    });
}

#[test]
fn the_page_cannot_see_the_watcher() {
    let profile = Profile::new("sessions-hidden");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/password.html"), TIMEOUT)
            .await
            .expect("goto");
        assert_eq!(
            evaluate(&browser, "typeof __sh1ftSensitive").await,
            "undefined"
        );
        assert_eq!(
            in_world(&browser, "typeof __sh1ftSensitive").await,
            "object"
        );
        browser.close().await;
    });
}

#[test]
fn a_self_signed_local_iframe_loads_through_the_pump() {
    let profile = Profile::new("sessions-tls");
    let server = Server::start();
    let tls = TlsServer::serving("sessions-tls", "frames-child.html");
    smol::block_on(async {
        let seen = Arc::new(Seen::default());
        let browser = start_recording(&profile, seen.clone()).await;
        let cross = format!("https://localhost:{}/frames-child.html", tls.port());
        let url = server.url(&format!("/frames.html?same=0&cross={cross}"));
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        loaded_iframe(&browser, &cross, &HashSet::new()).await;

        // The same server on the machine's LAN address: refused.
        let lan = format!(
            "https://{}:{}/frames-child.html",
            support::lan_ipv4(),
            tls.port()
        );
        let url = server.url(&format!("/frames.html?same=0&cross={lan}"));
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        let failure = until("the refused iframe", FRAME_LIMIT, async || {
            let events = seen.events();
            let request = events.iter().find_map(|e| {
                (e.method == "Network.requestWillBeSent"
                    && e.params["request"]["url"] == lan.as_str())
                .then(|| e.params["requestId"].clone())
            })?;
            events.iter().find_map(|e| {
                (e.method == "Network.loadingFailed" && e.params["requestId"] == request)
                    .then(|| e.params["errorText"].clone())
            })
        })
        .await;
        // The pump's `cancel` aborts the request.
        assert_eq!(failure, "net::ERR_ABORTED");
        assert!(iframe_targets(&browser, &lan).await.is_empty());
        browser.close().await;
    });
}

/// Tells `requests` each time a request for `url` starts, from the reader itself.
struct Starts {
    url: String,
    requests: smol::channel::Sender<()>,
}

impl Recorder for Starts {
    fn record(&self, event: &Event) {
        if event.method == "Network.requestWillBeSent" && event.params["request"]["url"] == self.url
        {
            let _ = self.requests.try_send(());
        }
    }
}

/// The page commits while the cross-origin iframe's certificate error waits, and Chromium drops
/// the error (spike 05). A same-origin sibling's commit alone drops about 3 loads in 100 on an
/// idle machine, so the page also commits every 0.2 ms from the start and most loads drop the
/// first error; the commits stop as soon as the frame's second request starts, the pump's
/// replay, so its new error is answered and the frame loads. Loaded until the pump has
/// recovered one, every load showing the iframe.
#[test]
fn a_dropped_certificate_error_is_recovered() {
    let profile = Profile::new("sessions-dropped");
    let server = Server::start();
    let tls = TlsServer::serving("sessions-dropped", "frames-child.html");
    smol::block_on(async {
        let cross = format!("https://localhost:{}/frames-child.html", tls.port());
        let (requests, started) = smol::channel::unbounded();
        let starts = Arc::new(Starts {
            url: cross.clone(),
            requests,
        });
        let browser = start_recording(&profile, starts).await;
        let url = server.url(&format!("/frames.html?commits=1&cross={cross}"));
        let mut old = HashSet::new();
        let mut loads = 0;
        while browser.recovered_certificate_drops() == 0 && loads < 100 {
            loads += 1;
            while started.try_recv().is_ok() {}
            let load = async {
                browser.page().goto(&url, TIMEOUT).await.expect("goto");
                loaded_iframe(&browser, &cross, &old).await
            };
            let stop_at_replay = async {
                for _ in 0..2 {
                    let _ = started.recv().await;
                }
                evaluate(&browser, "stopCommits()").await;
                std::future::pending().await
            };
            let iframe = smol::future::or(load, stop_at_replay).await;
            old.insert(iframe.frame_id);
        }
        assert!(
            browser.recovered_certificate_drops() >= 1,
            "no drop recovered in {loads} loads"
        );
        browser.close().await;
    });
}
