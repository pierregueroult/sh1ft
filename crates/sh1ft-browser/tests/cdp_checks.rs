//! The CDP behaviors step 2 of the browser is built on, checked in the pinned Chromium (spike
//! 05). Each test asserts what the design relies on, as observed and ruled on 2026-12-22 (the
//! certificate rule on page sessions only), so a failure after a pin move is a finding for the
//! design, not a test to bend. Raw `Cdp` only: no product code is involved.

mod support;

use serde_json::{Value, json};
use sh1ft_browser::{BrowserError, Cdp, Event, Recorder};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use support::{Profile, Server, TlsServer, within};

const LIMIT: Duration = Duration::from_secs(20);

/// The world the password watcher registers, and a stand-in for the watcher.
const WORLD: &str = "sh1ft";
const WATCHER: &str = "globalThis.__sh1ft = 1";

/// The design's buffer sizes for `Network.enable` (50 MB and 10 MB), as the plan writes them.
const TOTAL_BUFFER: u64 = 50 * 1024 * 1024;
const RESOURCE_BUFFER: u64 = 10 * 1024 * 1024;

/// A session the harness installed, as the design's pump would.
#[derive(Debug, Clone)]
struct Attached {
    session: String,
    target: String,
    kind: String,
    /// The session whose `attachedToTarget` reported it, `None` for the browser.
    reported_on: Option<String>,
    /// Each install call and its answer, in order.
    calls: Vec<(&'static str, Result<Value, BrowserError>)>,
}

impl Attached {
    fn answer(&self, method: &str) -> &Result<Value, BrowserError> {
        &self
            .calls
            .iter()
            .find(|(m, _)| *m == method)
            .unwrap_or_else(|| panic!("{method} not called on {}", self.session))
            .1
    }
}

/// Chromium on the pipe, with a pump that records every event, installs every page and iframe
/// target, lets every waiting target run and answers certificate errors on whichever session
/// raises them.
struct Chromium {
    cdp: Arc<Cdp>,
    seen: Arc<Mutex<Vec<Event>>>,
    attached: Arc<Mutex<Vec<Attached>>>,
    /// While set, certificate errors are recorded and left unanswered.
    hold: Arc<AtomicBool>,
    _pumps: [smol::Task<()>; 2],
    _child: smol::process::Child,
}

/// Console and network events, which the reader records instead of routing, join the rest.
struct Seen(Arc<Mutex<Vec<Event>>>);

impl Recorder for Seen {
    fn record(&self, event: &Event) {
        lock(&self.0).push(event.clone());
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Chromium {
    /// Launches Chromium and turns on browser-level auto-attach, waiting on start.
    async fn launch(profile: &Profile) -> Chromium {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::new(Seen(seen.clone()));
        let (cdp, child) = Cdp::launch(&support::chromium(), &profile.0, recorder).expect("launch");
        let cdp = Arc::new(cdp);
        let attached = Arc::new(Mutex::new(Vec::new()));
        let hold = Arc::new(AtomicBool::new(false));
        let lifecycle = smol::spawn(pump(
            cdp.clone(),
            cdp.events(),
            seen.clone(),
            attached.clone(),
            hold.clone(),
        ));
        let noise = smol::spawn(pump(
            cdp.clone(),
            cdp.noise(),
            seen.clone(),
            attached.clone(),
            hold.clone(),
        ));
        let chromium = Chromium {
            cdp,
            seen,
            attached,
            hold,
            _pumps: [lifecycle, noise],
            _child: child,
        };
        chromium
            .call(None, "Target.setAutoAttach", auto_attach())
            .await;
        chromium
    }

    async fn try_call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserError> {
        within(LIMIT, self.cdp.call(session, method, params)).await
    }

    async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Value {
        self.try_call(session, method, params)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    /// A new page, once the pump has installed it; its session.
    async fn open_page(&self) -> String {
        let created = self
            .call(None, "Target.createTarget", json!({"url": "about:blank"}))
            .await;
        let target = created["targetId"].as_str().expect("targetId").to_owned();
        let page = self
            .attached_where("our page", |a| {
                a.target == target && a.reported_on.is_none()
            })
            .await;
        for (method, answer) in &page.calls {
            assert!(answer.is_ok(), "{method} on the page: {answer:?}");
        }
        page.session
    }

    /// Navigates `session`'s main frame and waits for its `load`.
    async fn navigate(&self, session: &str, url: &str) {
        let mark = lock(&self.seen).len();
        let navigated = self
            .call(Some(session), "Page.navigate", json!({"url": url}))
            .await;
        assert!(navigated.get("errorText").is_none(), "{url}: {navigated}");
        self.event_where("the page's load", mark, |e| {
            e.session.as_deref() == Some(session) && e.method == "Page.loadEventFired"
        })
        .await;
    }

    /// The first event from `seen[mark..]` that passes `test`.
    async fn event_where(&self, what: &str, mark: usize, test: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(event) = lock(&self.seen).iter().skip(mark).find(|e| test(e)) {
                return event.clone();
            }
            assert!(Instant::now() < deadline, "no {what} within {LIMIT:?}");
            smol::Timer::after(Duration::from_millis(20)).await;
        }
    }

    /// The first installed session that passes `test`.
    async fn attached_where(&self, what: &str, test: impl Fn(&Attached) -> bool) -> Attached {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(found) = lock(&self.attached).iter().find(|a| test(a)) {
                return found.clone();
            }
            if Instant::now() >= deadline {
                let reported = lock(&self.seen)
                    .iter()
                    .filter(|e| {
                        e.method.starts_with("Target.") || e.method.starts_with("Security.")
                    })
                    .map(|e| format!("{:?} {} {}", e.session, e.method, e.params))
                    .collect::<Vec<_>>();
                panic!(
                    "no {what} within {LIMIT:?}; installed: {:#?}; target and security events: {reported:#?}",
                    self.all_attached()
                );
            }
            smol::Timer::after(Duration::from_millis(20)).await;
        }
    }

    fn all_attached(&self) -> Vec<Attached> {
        lock(&self.attached).clone()
    }

    /// `expression` in `session`'s default context, or in `context` when given.
    async fn evaluate(&self, session: &str, context: Option<u64>, expression: &str) -> Value {
        let mut params = json!({"expression": expression, "returnByValue": true});
        if let Some(context) = context {
            params["contextId"] = json!(context);
        }
        let reply = self.call(Some(session), "Runtime.evaluate", params).await;
        assert!(
            reply.get("exceptionDetails").is_none(),
            "{expression}: {reply}"
        );
        reply["result"].clone()
    }

    /// Waits until the frame of `session` has loaded `url`: a target's initial empty document is
    /// `complete` too, and an evaluation during a commit can fail (context destroyed), so both
    /// the URL and the state are read, and a failed read is tried again until the deadline.
    async fn loaded(&self, session: &str, url: &str) {
        let expected = format!("{url} complete");
        let deadline = Instant::now() + LIMIT;
        loop {
            let read = self
                .try_call(
                    Some(session),
                    "Runtime.evaluate",
                    json!({"expression": "location.href + ' ' + document.readyState", "returnByValue": true}),
                )
                .await;
            if read.is_ok_and(|reply| reply["result"]["value"] == expected.as_str()) {
                return;
            }
            assert!(Instant::now() < deadline, "{session} never loaded {url}");
            smol::Timer::after(Duration::from_millis(20)).await;
        }
    }

    /// The last `executionContextCreated` that passes `test`, once one has come.
    async fn context_where(&self, what: &str, test: impl Fn(&Event) -> bool) -> Event {
        self.event_where(what, 0, &test).await;
        lock(&self.seen)
            .iter()
            .rfind(|e| e.method == "Runtime.executionContextCreated" && test(e))
            .cloned()
            .unwrap_or_else(|| panic!("{what} vanished"))
    }
}

fn auto_attach() -> Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})
}

/// Records every event; installs attached pages and iframes, lets every attached target run;
/// answers `continue` to every certificate error (only test hosts are loaded), except while
/// `hold` is set: then the error is only recorded, for a test to answer late.
async fn pump(
    cdp: Arc<Cdp>,
    events: smol::channel::Receiver<Event>,
    seen: Arc<Mutex<Vec<Event>>>,
    attached: Arc<Mutex<Vec<Attached>>>,
    hold: Arc<AtomicBool>,
) {
    while let Ok(event) = events.recv().await {
        lock(&seen).push(event.clone());
        match event.method.as_str() {
            "Target.attachedToTarget" => {
                smol::spawn(install(cdp.clone(), event, attached.clone())).detach();
            }
            "Security.certificateError" if !hold.load(Ordering::Relaxed) => {
                let answer = cdp.call(
                    event.session.as_deref(),
                    "Security.handleCertificateError",
                    json!({"eventId": event.params["eventId"], "action": "continue"}),
                );
                smol::spawn(async move {
                    let _ = answer.await;
                })
                .detach();
            }
            _ => {}
        }
    }
}

/// A page's install on a page or iframe session, then `runIfWaitingForDebugger` for any target,
/// also when a step failed. The design installs `Security` on page sessions only; the harness
/// also calls it on iframe sessions on purpose, so the certificate test can assert the refusal
/// that rule rests on.
async fn install(cdp: Arc<Cdp>, event: Event, attached: Arc<Mutex<Vec<Attached>>>) {
    let info = &event.params["targetInfo"];
    let session = event.params["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let kind = info["type"].as_str().unwrap_or_default().to_owned();
    let s = Some(session.as_str());
    let mut calls = Vec::new();
    if kind == "page" || kind == "iframe" {
        let steps: [(&'static str, Value); 7] = [
            ("Security.enable", json!({})),
            (
                "Security.setOverrideCertificateErrors",
                json!({"override": true}),
            ),
            ("Page.enable", json!({})),
            ("Page.setLifecycleEventsEnabled", json!({"enabled": true})),
            ("Runtime.enable", json!({})),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": WATCHER, "worldName": WORLD, "runImmediately": false}),
            ),
            ("Target.setAutoAttach", auto_attach()),
        ];
        for (method, params) in steps {
            calls.push((method, cdp.call(s, method, params).await));
        }
    }
    let run = cdp
        .call(s, "Runtime.runIfWaitingForDebugger", json!({}))
        .await;
    calls.push(("Runtime.runIfWaitingForDebugger", run));
    lock(&attached).push(Attached {
        session,
        target: info["targetId"].as_str().unwrap_or_default().to_owned(),
        kind,
        reported_on: event.session,
        calls,
    });
}

/// `frames.html` on 127.0.0.1 holding a same-origin iframe and `cross` as its cross-origin one.
fn frames_url(server: &Server, cross: &str) -> String {
    server.url(&format!("/frames.html?cross={cross}"))
}

/// `frames.html` holding only `cross`: no other frame of the page commits while `cross` waits
/// for its certificate answer (see `a_commit_in_the_page_drops_a_waiting_certificate_error`).
fn alone_url(server: &Server, cross: &str) -> String {
    server.url(&format!("/frames.html?same=0&cross={cross}"))
}

/// The ids of every frame in a `Page.getFrameTree` answer.
fn frame_ids(tree: &Value, ids: &mut Vec<String>) {
    if let Some(id) = tree["frame"]["id"].as_str() {
        ids.push(id.to_owned());
    }
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        frame_ids(child, ids);
    }
}

#[test]
fn cross_origin_iframes_attach_as_their_own_target() {
    let profile = Profile::new("cdp-attach");
    let server = Server::start();
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let cross = server.url_on("localhost", "/frames-child.html");
        chromium.navigate(&page, &frames_url(&server, &cross)).await;

        let child = chromium
            .attached_where("an iframe target", |a| a.kind == "iframe")
            .await;
        assert!(child.answer("Runtime.runIfWaitingForDebugger").is_ok());
        chromium
            .event_where("the iframe's load", 0, |e| {
                e.session.as_deref() == Some(child.session.as_str())
                    && e.method == "Page.loadEventFired"
            })
            .await;
        let title = chromium
            .evaluate(&child.session, None, "document.title")
            .await;
        assert_eq!(title["value"], "Brumelonde - Cadre");

        // Observed in 159: the iframe attaches once, on its page's session only; browser-level
        // auto-attach reports pages and workers, never an iframe. The same-origin iframe stays
        // in the page's target.
        let iframes = chromium
            .all_attached()
            .into_iter()
            .filter(|a| a.kind == "iframe")
            .map(|a| a.reported_on)
            .collect::<Vec<_>>();
        assert_eq!(iframes, [Some(page.clone())], "where iframes attached");
    });
}

#[test]
fn a_certificate_error_in_a_cross_origin_iframe_reaches_us() {
    let profile = Profile::new("cdp-cert");
    let server = Server::start();
    let tls = TlsServer::serving("cdp-cert", "frames-child.html");
    let other = TlsServer::serving("cdp-cert-other", "frames-child.html");
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let cross = format!("https://localhost:{}/frames-child.html", tls.port());
        chromium.navigate(&page, &alone_url(&server, &cross)).await;

        // Observed in 159: the error of the iframe's first document is raised on the page's
        // session, the top-level target, and answering it there loads the iframe.
        let error = chromium
            .event_where("a certificate error", 0, |e| {
                e.method == "Security.certificateError"
            })
            .await;
        assert_eq!(error.params["requestURL"], cross.as_str());
        assert_eq!(error.session.as_deref(), Some(page.as_str()));
        let child = chromium
            .attached_where("an iframe target", |a| a.kind == "iframe")
            .await;
        chromium.loaded(&child.session, &cross).await;
        let title = chromium
            .evaluate(&child.session, None, "document.title")
            .await;
        assert_eq!(title["value"], "Brumelonde - Cadre");

        // Observed in 159: an iframe session refuses the Security domain, which is why the
        // design installs the certificate rule on page sessions only (ruling of 2026-12-22).
        let top_level_only = BrowserError::Protocol {
            code: -32000,
            message: "Command can only be executed on top-level targets".into(),
        };
        assert_eq!(child.answer("Security.enable"), &Err(top_level_only));
        assert!(
            child
                .answer("Security.setOverrideCertificateErrors")
                .is_err()
        );

        // A later navigation inside the out-of-process iframe, to a new certificate: its error
        // is raised on the page's session too, and the same answer lets it load.
        let mark = lock(&chromium.seen).len();
        let next = format!("https://localhost:{}/frames-child.html", other.port());
        chromium
            .evaluate(&child.session, None, &format!("location.href = '{next}'"))
            .await;
        let error = chromium
            .event_where("the second certificate error", mark, |e| {
                e.method == "Security.certificateError"
            })
            .await;
        assert_eq!(error.params["requestURL"], next.as_str());
        assert_eq!(error.session.as_deref(), Some(page.as_str()));
        chromium.loaded(&child.session, &next).await;
    });
}

#[test]
fn the_registered_world_exists_in_every_frame() {
    let profile = Profile::new("cdp-world");
    let server = Server::start();
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let cross = server.url_on("localhost", "/frames-child.html");
        chromium.navigate(&page, &frames_url(&server, &cross)).await;
        let child = chromium
            .attached_where("an iframe target", |a| a.kind == "iframe")
            .await;
        chromium.loaded(&child.session, &cross).await;

        // The page's tree holds the main frame and the same-origin iframe; the cross-origin one
        // is in its own target's tree only.
        let mut frames = Vec::new();
        for session in [&page, &child.session] {
            let tree = chromium
                .call(Some(session), "Page.getFrameTree", json!({}))
                .await;
            let mut ids = Vec::new();
            frame_ids(&tree["frameTree"], &mut ids);
            frames.extend(ids.into_iter().map(|id| (session.clone(), id)));
        }
        assert_eq!(frames.len(), 3, "{frames:?}");

        // Contexts come through the lifecycle channel, read by the pump: each is waited for. A frame
        // can also hold the default context of the target's initial `about:blank` (origin
        // `://`), so the default context taken is the one with the world's origin.
        for (session, frame) in &frames {
            let of_frame = |e: &Event| {
                e.method == "Runtime.executionContextCreated"
                    && e.session.as_deref() == Some(session.as_str())
                    && e.params["context"]["auxData"]["frameId"] == frame.as_str()
            };
            let world = chromium
                .context_where(&format!("the {WORLD} world of frame {frame}"), |e| {
                    let context = &e.params["context"];
                    of_frame(e)
                        && context["auxData"]["type"] == "isolated"
                        && context["name"] == WORLD
                })
                .await;
            let origin = world.params["context"]["origin"].clone();
            let main = chromium
                .context_where(&format!("the default context of frame {frame}"), |e| {
                    let context = &e.params["context"];
                    of_frame(e)
                        && context["auxData"]["isDefault"] == true
                        && context["origin"] == origin
                })
                .await;
            let world = world.params["context"]["id"].as_u64().expect("world id");
            let main = main.params["context"]["id"].as_u64().expect("context id");
            let inside = chromium
                .evaluate(session, Some(world), "globalThis.__sh1ft")
                .await;
            assert_eq!(inside["value"], 1, "frame {frame}: {inside}");
            let outside = chromium
                .evaluate(session, Some(main), "globalThis.__sh1ft")
                .await;
            assert_eq!(outside["type"], "undefined", "frame {frame}: {outside}");
        }
        assert_eq!(chromium.cdp.dropped(), 0, "events were lost");
    });
}

#[test]
fn a_body_is_gone_once_a_new_document_commits() {
    let profile = Profile::new("cdp-body");
    let server = Server::start();
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let buffers =
            json!({"maxTotalBufferSize": TOTAL_BUFFER, "maxResourceBufferSize": RESOURCE_BUFFER});
        chromium.call(Some(&page), "Network.enable", buffers).await;
        let index = server.url("/index.html");
        chromium.navigate(&page, &index).await;
        let sent = chromium
            .event_where("the document request", 0, |e| {
                e.method == "Network.requestWillBeSent"
                    && e.params["request"]["url"] == index.as_str()
            })
            .await;
        let request = sent.params["requestId"]
            .as_str()
            .expect("requestId")
            .to_owned();
        chromium
            .event_where("the document's end", 0, |e| {
                e.method == "Network.loadingFinished" && e.params["requestId"] == request.as_str()
            })
            .await;
        let body = chromium
            .call(
                Some(&page),
                "Network.getResponseBody",
                json!({"requestId": request}),
            )
            .await;
        assert!(
            body["body"]
                .as_str()
                .is_some_and(|b| b.contains("Hôtel Brumelonde")),
            "{body}"
        );

        chromium.navigate(&page, &server.url("/title.html")).await;
        let gone = chromium
            .try_call(
                Some(&page),
                "Network.getResponseBody",
                json!({"requestId": request}),
            )
            .await;
        assert_eq!(
            gone,
            Err(BrowserError::Protocol {
                code: -32000,
                message: "No resource with given identifier found".into(),
            })
        );
    });
}

/// Seven runs of each measure, interleaved.
const RUNS: usize = 7;

/// The wrapper of the design's "Where the script runs", with its options.
fn wrapper(source: &str) -> String {
    let options = json!({
        "isUnderTest": false,
        "sdkLanguage": "javascript",
        "testIdAttributeName": "data-testid",
        "stableRafCount": 1,
        "browserName": "chromium",
        "shouldPrependErrorPrefix": true,
        "isUtilityWorld": true,
        "frameSeq": 0,
        "customEngines": [],
    });
    format!(
        "(() => {{ const module = {{}}; {source}\n; return new (module.exports.InjectedScript())(globalThis, {options}); }})()"
    )
}

/// Median and max, in milliseconds.
fn spread(mut times: Vec<f64>) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], times[times.len() - 1])
}

/// Run by hand with `SH1FT_INJECTED=<the extracted script>`, 7 runs of each measure,
/// interleaved, on a fresh document each time:
/// - settle: a `Runtime.evaluate` of `0` right after `load`, the time the renderer is still
///   busy laying out the page (counted apart, so it does not inflate the script's cost);
/// - script: the wrapper's `Runtime.evaluate` in the `sh1ft` world, on `index.html` and on the
///   5,000-row `rows.html`;
/// - snapshot: a full `ariaSnapshot(document.body, {mode: 'ai'})` on `rows.html`, around the
///   CDP call (the text comes back whole, as when it is written to a file) and inside the page.
#[test]
#[ignore = "needs SH1FT_INJECTED, run by hand"]
fn the_injected_script_costs() {
    let path = std::env::var_os("SH1FT_INJECTED").expect("SH1FT_INJECTED");
    let source = std::fs::read_to_string(path).expect("the injected script");
    let wrapped = wrapper(&source);
    let profile = Profile::new("cdp-cost");
    let server = Server::start();
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let mut times: [Vec<f64>; 5] = Default::default();
        let mut size = 0;
        for _ in 0..RUNS {
            for fixture in ["/index.html", "/rows.html"] {
                let large = fixture == "/rows.html";
                let mark = lock(&chromium.seen).len();
                chromium.navigate(&page, &server.url(fixture)).await;
                let world = chromium
                    .event_where("the sh1ft world", mark, |e| {
                        e.session.as_deref() == Some(page.as_str())
                            && e.method == "Runtime.executionContextCreated"
                            && e.params["context"]["name"] == WORLD
                    })
                    .await;
                let context = world.params["context"]["id"].clone();
                let in_world = |expression: &str| json!({"expression": expression, "contextId": context, "returnByValue": false});
                let started = Instant::now();
                chromium
                    .call(Some(&page), "Runtime.evaluate", in_world("0"))
                    .await;
                if large {
                    times[0].push(millis(started));
                }

                let started = Instant::now();
                let made = chromium
                    .call(Some(&page), "Runtime.evaluate", in_world(&wrapped))
                    .await;
                times[if large { 2 } else { 1 }].push(millis(started));
                assert!(made.get("exceptionDetails").is_none(), "{made}");
                if !large {
                    continue;
                }

                let started = Instant::now();
                let snapshot = chromium
                    .call(
                        Some(&page),
                        "Runtime.callFunctionOn",
                        json!({
                            "objectId": made["result"]["objectId"],
                            "functionDeclaration": SNAPSHOT,
                            "returnByValue": true,
                        }),
                    )
                    .await;
                times[3].push(millis(started));
                let value = &snapshot["result"]["value"];
                times[4].push(value["ms"].as_f64().expect("the time in the page"));
                let text = value["text"].as_str().unwrap_or_default();
                assert!(text.contains("R-05000"), "the snapshot misses the last row");
                size = text.chars().count();
            }
        }
        let names = [
            "settle after load, rows.html",
            "script, index.html",
            "script, rows.html",
            "snapshot, rows.html, round trip",
            "snapshot, rows.html, in the page",
        ];
        for (name, times) in names.into_iter().zip(times) {
            let first = times[0];
            let (median, max) = spread(times);
            println!("{name}: median {median:.1} ms, max {max:.1} ms, first {first:.1} ms");
        }
        println!("snapshot size: {size} characters");
    });
}

/// A full snapshot and the time it took inside the page.
const SNAPSHOT: &str = "function() { \
    const started = performance.now(); \
    const text = this.ariaSnapshot(document.body, { mode: 'ai' }); \
    return { ms: performance.now() - started, text }; }";

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// Observed in 159: while a certificate error waits for its answer, any navigation that commits
/// in the page (a sibling iframe's document, even a same-document `pushState`) makes Chromium
/// cancel the waiting request (`net::ERR_ABORTED`) and forget the error: a later answer is
/// refused with `Unknown event id`, and no new error comes. Navigating the frame again raises a
/// new error, and answering it loads the frame.
#[test]
fn a_commit_in_the_page_drops_a_waiting_certificate_error() {
    let profile = Profile::new("cdp-cert-dropped");
    let server = Server::start();
    let tls = TlsServer::serving("cdp-cert-dropped", "frames-child.html");
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let cross = format!("https://localhost:{}/frames-child.html", tls.port());
        chromium.hold.store(true, Ordering::Relaxed);
        chromium
            .call(
                Some(&page),
                "Page.navigate",
                json!({"url": alone_url(&server, &cross)}),
            )
            .await;
        let error = chromium
            .event_where("a certificate error", 0, |e| {
                e.method == "Security.certificateError"
            })
            .await;
        let requested = chromium
            .event_where("the iframe's navigation", 0, |e| {
                e.method == "Page.frameRequestedNavigation" && e.params["url"] == cross.as_str()
            })
            .await;
        assert_eq!(
            requested.session.as_deref(),
            Some(page.as_str()),
            "a first load is requested on the page's session"
        );
        let frame = requested.params["frameId"]
            .as_str()
            .expect("frameId")
            .to_owned();

        let mark = lock(&chromium.seen).len();
        chromium
            .evaluate(&page, None, "history.pushState({}, '', '#plus-tard')")
            .await;
        chromium
            .event_where("the iframe's abort", mark, |e| {
                e.method == "Page.frameStoppedLoading" && e.params["frameId"] == frame.as_str()
            })
            .await;
        let late = chromium
            .try_call(
                Some(&page),
                "Security.handleCertificateError",
                json!({"eventId": error.params["eventId"], "action": "continue"}),
            )
            .await;
        assert_eq!(
            late,
            Err(BrowserError::Protocol {
                code: -32000,
                message: format!("Unknown event id: {}", error.params["eventId"]),
            })
        );
        // Nothing may come later either: give it a bounded moment before checking.
        smol::Timer::after(Duration::from_millis(500)).await;
        let errors = lock(&chromium.seen)
            .iter()
            .filter(|e| e.method == "Security.certificateError")
            .count();
        assert_eq!(errors, 1, "no new error comes by itself");
        assert!(
            !chromium.all_attached().iter().any(|a| a.kind == "iframe"),
            "the dropped iframe has no target"
        );

        // The recovery: navigate that frame again; its new error is answered at once.
        chromium.hold.store(false, Ordering::Relaxed);
        let mark = lock(&chromium.seen).len();
        chromium
            .call(
                Some(&page),
                "Page.navigate",
                json!({"url": cross, "frameId": frame}),
            )
            .await;
        chromium
            .event_where("the new certificate error", mark, |e| {
                e.method == "Security.certificateError"
            })
            .await;
        let child = chromium
            .attached_where("the iframe target", |a| a.kind == "iframe")
            .await;
        chromium.loaded(&child.session, &cross).await;
    });
}

/// The same drop for a later navigation inside an out-of-process iframe already loaded from a
/// self-signed local URL, observed in 159: its `Page.frameRequestedNavigation` comes on the
/// iframe's own session (the frame id is the iframe target's id), its certificate error on the
/// page's session; a commit in the page drops it and the iframe keeps its old document; and
/// `Page.navigate {url, frameId}` sent on the page's session recovers it.
#[test]
fn a_dropped_error_in_a_loaded_iframe_is_recovered_from_the_page() {
    let profile = Profile::new("cdp-cert-dropped-later");
    let server = Server::start();
    let first = TlsServer::serving("cdp-cert-dropped-1", "frames-child.html");
    let second = TlsServer::serving("cdp-cert-dropped-2", "frames-child.html");
    smol::block_on(async {
        let chromium = Chromium::launch(&profile).await;
        let page = chromium.open_page().await;
        let cross = format!("https://localhost:{}/frames-child.html", first.port());
        chromium.navigate(&page, &alone_url(&server, &cross)).await;
        let child = chromium
            .attached_where("the iframe target", |a| a.kind == "iframe")
            .await;
        chromium.loaded(&child.session, &cross).await;

        chromium.hold.store(true, Ordering::Relaxed);
        let mark = lock(&chromium.seen).len();
        let next = format!("https://localhost:{}/frames-child.html", second.port());
        chromium
            .evaluate(&child.session, None, &format!("location.href = '{next}'"))
            .await;
        let error = chromium
            .event_where("the certificate error", mark, |e| {
                e.method == "Security.certificateError"
            })
            .await;
        assert_eq!(error.params["requestURL"], next.as_str());
        assert_eq!(error.session.as_deref(), Some(page.as_str()));
        let requested = chromium
            .event_where("the iframe's navigation request", mark, |e| {
                e.method == "Page.frameRequestedNavigation" && e.params["url"] == next.as_str()
            })
            .await;
        assert_eq!(
            requested.session.as_deref(),
            Some(child.session.as_str()),
            "the request is reported on the iframe's own session"
        );
        let frame = requested.params["frameId"]
            .as_str()
            .expect("frameId")
            .to_owned();
        assert_eq!(
            frame, child.target,
            "an iframe target's frame id is its target id"
        );

        let mark = lock(&chromium.seen).len();
        chromium
            .evaluate(&page, None, "history.pushState({}, '', '#plus-tard')")
            .await;
        chromium
            .event_where("the iframe's abort", mark, |e| {
                e.method == "Page.frameStoppedLoading" && e.params["frameId"] == frame.as_str()
            })
            .await;
        let late = chromium
            .try_call(
                Some(&page),
                "Security.handleCertificateError",
                json!({"eventId": error.params["eventId"], "action": "continue"}),
            )
            .await;
        assert_eq!(
            late,
            Err(BrowserError::Protocol {
                code: -32000,
                message: format!("Unknown event id: {}", error.params["eventId"]),
            })
        );
        chromium.loaded(&child.session, &cross).await;

        chromium.hold.store(false, Ordering::Relaxed);
        chromium
            .call(
                Some(&page),
                "Page.navigate",
                json!({"url": next, "frameId": frame}),
            )
            .await;
        chromium.loaded(&child.session, &next).await;
    });
}
