//! Headless probes without a window: version, emulation, certificates, events, memory.

use crate::cdp::{self, Browser, Event};
use crate::{flag, opt};
use serde_json::{Value, json};
use std::process::Command;
use std::time::{Duration, Instant};

fn launch() -> std::sync::Arc<Browser> {
    Browser::launch(&cdp::default_executable(), &[]).expect("launch Chromium (run fetch.sh first)")
}

/// Step 2: `Browser.getVersion` over the pipe, then no TCP socket in the whole tree.
pub fn version() {
    let start = Instant::now();
    let browser = launch();
    let reply = browser.call("Browser.getVersion", json!({}), None).expect("Browser.getVersion");
    println!("pid {} reply after {:?}", browser.pid, start.elapsed());
    println!("{}", serde_json::to_string_pretty(&reply).expect("json"));
    std::thread::sleep(Duration::from_secs(2));
    let pids = Command::new("pgrep").args(["-g", &browser.pid.to_string()]).output().expect("pgrep");
    let list = String::from_utf8_lossy(&pids.stdout).trim().replace('\n', ",");
    println!("process group: {list}");
    let lsof = Command::new("lsof").args(["-a", "-n", "-P", "-i", "-p", &list]).output().expect("lsof");
    println!("lsof -a -n -P -i -p <group>: {:?} (empty = no socket)", String::from_utf8_lossy(&lsof.stdout));
    browser.close();
}

fn page(browser: &Browser, events: &std::sync::mpsc::Receiver<Event>, url: &str) -> String {
    browser
        .call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }), None)
        .expect("setAutoAttach");
    browser.new_page(events, url, None).expect("new page")
}

fn navigate_and_wait(browser: &Browser, events: &std::sync::mpsc::Receiver<Event>, session: &str, url: &str) -> Value {
    browser.call("Page.enable", json!({}), Some(session)).expect("Page.enable");
    let nav = browser.call("Page.navigate", json!({ "url": url }), Some(session)).expect("Page.navigate");
    cdp::wait_event(events, Duration::from_secs(20), |e| e.method == "Page.loadEventFired" && e.session == session);
    nav
}

fn eval(browser: &Browser, session: &str, expr: &str) -> Value {
    browser
        .call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": true }), Some(session))
        .map(|r| r["result"]["value"].clone())
        .unwrap_or_else(|e| e)
}

fn save_png(path: &str, b64: &str) {
    std::fs::write(path, cdp::base64_decode(b64.as_bytes())).expect("write png");
    let img = image::open(path).map(|i| (i.width(), i.height())).ok();
    println!("  wrote {path} size {img:?}");
}

/// Step 7: device metrics, screenshots with and without `captureBeyondViewport`.
pub fn emulate(args: &[String]) {
    let url = opt(args, "--url").expect("--url");
    let out = opt(args, "--out").expect("--out");
    let browser = launch();
    let events = browser.take_events();
    let session = page(&browser, &events, "about:blank");
    let metrics = json!({ "width": 1280, "height": 800, "deviceScaleFactor": 2, "mobile": false });
    browser.call("Emulation.setDeviceMetricsOverride", metrics, Some(&session)).expect("metrics");
    let t = Instant::now();
    navigate_and_wait(&browser, &events, &session, url);
    println!("loaded {url} in {:?}", t.elapsed());
    std::thread::sleep(Duration::from_millis(1500));
    let info = eval(
        &browser,
        &session,
        "JSON.stringify({dpr: devicePixelRatio, w: innerWidth, h: innerHeight, title: document.title, \
         scrollH: document.documentElement.scrollHeight, ua: navigator.userAgent, \
         fonts: [...document.fonts].map(f => f.family + ':' + f.status), \
         module: window.__moduleLoaded || null, grid: getComputedStyle(document.body).display, \
         webdriver: navigator.webdriver})",
    );
    println!("page: {info}");
    for (name, beyond) in [("viewport", false), ("beyond", true)] {
        let t = Instant::now();
        let shot = browser
            .call("Page.captureScreenshot", json!({ "format": "png", "captureBeyondViewport": beyond }), Some(&session))
            .expect("captureScreenshot");
        println!("captureScreenshot captureBeyondViewport={beyond} in {:?}", t.elapsed());
        save_png(&format!("{out}/{name}.png"), shot["data"].as_str().unwrap_or_default());
    }
    let layout = browser.call("Page.getLayoutMetrics", json!({}), Some(&session)).expect("layout");
    let content = &layout["cssContentSize"];
    let clip = json!({ "x": 0, "y": 0, "width": content["width"], "height": content["height"], "scale": 1 });
    let shot = browser
        .call("Page.captureScreenshot", json!({ "format": "png", "captureBeyondViewport": true, "clip": clip }), Some(&session))
        .expect("full page");
    save_png(&format!("{out}/fullpage-clip.png"), shot["data"].as_str().unwrap_or_default());
    browser.close();
}

/// Step 8: which CDP mechanism accepts a certificate error for one exact host.
pub fn certs(args: &[String]) {
    let port = opt(args, "--port").expect("--port of the HTTPS fixture");
    let good = format!("https://localhost:{port}/index.html");
    let other = format!("https://127.0.0.1:{port}/index.html");
    let redirect = format!("https://localhost:{port}/redirect?to=https://127.0.0.1:{port}/index.html");

    println!("== A. Security.setOverrideCertificateErrors + certificateError, accept host localhost only");
    {
        let browser = launch();
        let events = browser.take_events();
        let session = page(&browser, &events, "about:blank");
        let r = browser.call("Security.enable", json!({}), Some(&session));
        println!("  Security.enable (page session): {r:?}");
        let r = browser.call("Security.setOverrideCertificateErrors", json!({ "override": true }), Some(&session));
        println!("  setOverrideCertificateErrors (page session): {r:?}");
        let rb = browser.call("Security.setOverrideCertificateErrors", json!({ "override": true }), None);
        println!("  setOverrideCertificateErrors (browser session): {rb:?}");
        browser.call("Page.enable", json!({}), Some(&session)).expect("Page.enable");
        for url in [&good, &other, &redirect] {
            let outcome = navigate_answering(&browser, &events, &session, url);
            println!("  {url}: {outcome}");
        }
        browser.close();
    }

    println!("== B. Fetch.enable handleAuthRequests (TLS errors are not auth requests)");
    {
        let browser = launch();
        let events = browser.take_events();
        let session = page(&browser, &events, "about:blank");
        let r = browser.call("Fetch.enable", json!({ "handleAuthRequests": true, "patterns": [{ "urlPattern": "*" }] }), Some(&session));
        println!("  Fetch.enable: {r:?}");
        browser.call("Page.enable", json!({}), Some(&session)).expect("Page.enable");
        browser.call("Network.enable", json!({}), Some(&session)).expect("Network.enable");
        browser.send("Page.navigate", json!({ "url": good }), Some(&session));
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut seen = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(e) = events.recv_timeout(left) else { break };
            match e.method.as_str() {
                "Fetch.requestPaused" => {
                    seen.push("Fetch.requestPaused".to_string());
                    browser.send("Fetch.continueRequest", json!({ "requestId": e.params["requestId"] }), Some(&session));
                }
                "Fetch.authRequired" => seen.push("Fetch.authRequired".into()),
                "Network.loadingFailed" => seen.push(format!("loadingFailed {}", e.params["errorText"])),
                "Page.loadEventFired" => {
                    seen.push("loadEventFired".into());
                    break;
                }
                _ => {}
            }
        }
        println!("  events: {seen:?}");
        println!("  final URL: {}", eval(&browser, &session, "location.href"));
        browser.close();
    }

    println!("== C. Security.setIgnoreCertificateErrors in one browser context");
    {
        let browser = launch();
        let events = browser.take_events();
        browser
            .call("Target.setAutoAttach", json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }), None)
            .expect("setAutoAttach");
        let ctx_a = browser.call("Target.createBrowserContext", json!({ "disposeOnDetach": true }), None).expect("ctx a");
        let ctx_b = browser.call("Target.createBrowserContext", json!({ "disposeOnDetach": true }), None).expect("ctx b");
        let a = ctx_a["browserContextId"].as_str().unwrap_or_default().to_owned();
        let b = ctx_b["browserContextId"].as_str().unwrap_or_default().to_owned();
        let sa = browser.new_page(&events, "about:blank", Some(&a)).expect("page a");
        let sb = browser.new_page(&events, "about:blank", Some(&b)).expect("page b");
        let r = browser.call("Security.setIgnoreCertificateErrors", json!({ "ignore": true }), Some(&sa));
        println!("  setIgnoreCertificateErrors on context A's page session: {r:?}");
        for (label, s) in [("A", &sa), ("B", &sb)] {
            browser.call("Page.enable", json!({}), Some(s)).expect("Page.enable");
            for url in [&good, &other] {
                let outcome = navigate_plain(&browser, &events, s, url);
                println!("  context {label} {url}: {outcome}");
            }
        }
        let r = browser.call("Security.setIgnoreCertificateErrors", json!({ "ignore": true }), None);
        println!("  setIgnoreCertificateErrors on the browser session: {r:?}");
        let outcome = navigate_plain(&browser, &events, &sb, &other);
        println!("  after browser-wide ignore, context B {other}: {outcome}");
        browser.close();
    }
    if flag(args, "--spki") {
        println!("(spki flag test is run by hand, see the spike page)");
    }
}

/// Navigates and answers each `Security.certificateError`: continue for host `localhost`, cancel otherwise.
fn navigate_answering(browser: &Browser, events: &std::sync::mpsc::Receiver<Event>, session: &str, url: &str) -> String {
    browser.send("Page.navigate", json!({ "url": url }), Some(session));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut log = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(e) = events.recv_timeout(left) else { break };
        match e.method.as_str() {
            "Security.certificateError" => {
                let req = e.params["requestURL"].as_str().unwrap_or_default();
                let host = req.split("://").nth(1).and_then(|r| r.split(['/', ':']).next()).unwrap_or_default();
                let action = if host == "localhost" { "continue" } else { "cancel" };
                log.push(format!("certificateError({}, {req}) -> {action} [session {:?}]", e.params["errorType"], e.session));
                let target = if e.session.is_empty() { None } else { Some(e.session.as_str()) };
                let r = browser.call("Security.handleCertificateError", json!({ "eventId": e.params["eventId"], "action": action }), target);
                if let Err(err) = r {
                    log.push(format!("handleCertificateError error {err}"));
                }
            }
            "Page.loadEventFired" if e.session == session => break,
            _ => {}
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    log.push(format!("final location {} title {}", eval(browser, session, "location.href"), eval(browser, session, "document.title")));
    log.join("; ")
}

fn navigate_plain(browser: &Browser, events: &std::sync::mpsc::Receiver<Event>, session: &str, url: &str) -> String {
    let nav = browser.call("Page.navigate", json!({ "url": url }), Some(session));
    cdp::wait_event(events, Duration::from_secs(8), |e| e.method == "Page.loadEventFired" && e.session == session);
    let err = nav.as_ref().ok().and_then(|n| n.get("errorText")).cloned().unwrap_or(Value::Null);
    format!("errorText {err}, title {}", eval(browser, session, "document.title"))
}

/// Step 9: observe the bug events once each on the events fixture.
pub fn events(args: &[String]) {
    let url = opt(args, "--url").expect("--url");
    let browser = launch();
    let events = browser.take_events();
    let session = page(&browser, &events, "about:blank");
    for domain in ["Runtime.enable", "Log.enable", "Network.enable", "Page.enable"] {
        browser.call(domain, json!({}), Some(&session)).expect(domain);
    }
    browser.send("Page.navigate", json!({ "url": url }), Some(&session));
    let wanted = [
        "Runtime.consoleAPICalled",
        "Log.entryAdded",
        "Runtime.exceptionThrown",
        "Network.responseReceived",
        "Network.loadingFailed",
        "Page.screencastFrame",
    ];
    let all = cdp::collect_events(&events, Duration::from_secs(4));
    browser.call("Page.startScreencast", json!({ "format": "jpeg", "quality": 60 }), Some(&session)).expect("screencast");
    let frames = cdp::collect_events(&events, Duration::from_secs(1));
    for name in wanted {
        let hits: Vec<&Event> = all.iter().chain(frames.iter()).filter(|e| e.method == name).collect();
        println!("{name}: {} seen", hits.len());
        for e in hits.iter().take(4) {
            let summary = match name {
                "Runtime.consoleAPICalled" => format!("{} {}", e.params["type"], e.params["args"][0]["value"]),
                "Log.entryAdded" => format!("{} {} {}", e.params["entry"]["source"], e.params["entry"]["level"], e.params["entry"]["text"]),
                "Runtime.exceptionThrown" => format!(
                    "{} / {}",
                    e.params["exceptionDetails"]["text"],
                    e.params["exceptionDetails"]["exception"]["description"].as_str().unwrap_or("").lines().next().unwrap_or("")
                ),
                "Network.responseReceived" => format!("{} {}", e.params["response"]["status"], e.params["response"]["url"]),
                "Network.loadingFailed" => format!("{} {} canceled={}", e.params["type"], e.params["errorText"], e.params["canceled"]),
                _ => format!("metadata {}", e.params["metadata"]),
            };
            println!("  {summary}");
        }
    }
    browser.close();
}

/// Step 10: N browsers, one tab each on the same page, RSS of each tree after 30 s.
pub fn memory(args: &[String]) {
    let url = opt(args, "--url").expect("--url");
    let n: usize = opt(args, "--count").and_then(|v| v.parse().ok()).unwrap_or(1);
    let settle: u64 = opt(args, "--settle").and_then(|v| v.parse().ok()).unwrap_or(30);
    let mut browsers = Vec::new();
    for _ in 0..n {
        let browser = launch();
        let events = browser.take_events();
        let session = page(&browser, &events, "about:blank");
        navigate_and_wait(&browser, &events, &session, url);
        // Keep draining events so the pipe never fills.
        std::thread::spawn(move || while events.recv().is_ok() {});
        browsers.push(browser);
    }
    std::thread::sleep(Duration::from_secs(settle));
    let mut total_tree = 0.0;
    let mut total_group = 0.0;
    let mut total_fp = 0.0;
    for b in &browsers {
        let tree = cdp::tree_rss_mb(b.pid);
        let group = cdp::group_rss_mb(b.pid);
        let fp = cdp::tree_footprint_mb(b.pid);
        println!("browser {} tree rss {tree:.0} MiB, group rss {group:.0} MiB, tree footprint {fp:.0} MiB", b.pid);
        total_tree += tree;
        total_group += group;
        total_fp += fp;
    }
    let procs = Command::new("pgrep").args(["-g", &browsers[0].pid.to_string()]).output().expect("pgrep");
    println!(
        "count {n}: total tree rss {total_tree:.0} MiB, total group rss {total_group:.0} MiB, total footprint {total_fp:.0} MiB, per browser rss {:.0} MiB footprint {:.0} MiB, processes in first group {}",
        total_tree / n as f64,
        total_fp / n as f64,
        String::from_utf8_lossy(&procs.stdout).lines().count()
    );
    for b in &browsers {
        b.close();
    }
}

/// Step 4 offline: decode time of one JPEG frame saved by `view --save-frame`.
pub fn decode(args: &[String]) {
    let path = opt(args, "--file").expect("--file");
    let bytes = std::fs::read(path).expect("read jpeg");
    let mut times = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let mut data = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).expect("decode").into_rgba8();
        for px in data.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    println!("{path}: {} bytes, median {:.2} ms, p95 {:.2} ms", bytes.len(), times[25], times[47]);
}
