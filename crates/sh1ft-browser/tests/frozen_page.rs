//! Why a page off screen is never frozen (`Page.setWebLifecycleState`), checked in the pinned
//! Chromium: frozen, the page runs no timer, so a command that waits on one hangs; set active
//! again, it stays hidden and runs no animation frame. A failure after a pin move is a finding
//! for the design (`docs/integrations/browser.md`, Idle stop), not a test to bend.

mod support;

use serde_json::{Value, json};
use sh1ft_browser::Browser;
use std::time::Duration;
use support::{Profile, Server, start};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Long enough for a 10 ms timer or an animation frame of a page that runs.
const STALLED: Duration = Duration::from_secs(2);

/// `method` on the page's session; `None` when no answer comes within [`STALLED`].
async fn call_within(browser: &Browser, method: &str, params: Value) -> Option<Value> {
    let call = browser
        .cdp()
        .call(Some(browser.page().session()), method, params);
    smol::future::or(async { Some(call.await.expect(method)) }, async {
        smol::Timer::after(STALLED).await;
        None
    })
    .await
}

async fn evaluate(browser: &Browser, expression: &str) -> Option<Value> {
    let params = json!({"expression": expression, "awaitPromise": true, "returnByValue": true});
    call_within(browser, "Runtime.evaluate", params)
        .await
        .map(|reply| reply["result"]["value"].clone())
}

async fn set_state(browser: &Browser, state: &str) {
    let params = json!({"state": state});
    let set = call_within(browser, "Page.setWebLifecycleState", params).await;
    assert!(set.is_some(), "{state}: no answer");
}

const TIMER: &str = "new Promise(r => setTimeout(() => r('timer'), 10))";
const FRAME: &str = "new Promise(r => requestAnimationFrame(() => r('frame')))";

#[test]
fn a_frozen_page_runs_no_timer_and_stays_hidden() {
    let profile = Profile::new("frozen");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        browser
            .page()
            .goto(&server.url("/animated.html"), TIMEOUT)
            .await
            .expect("goto");
        assert_eq!(evaluate(&browser, TIMER).await, Some(json!("timer")));
        assert_eq!(evaluate(&browser, FRAME).await, Some(json!("frame")));

        set_state(&browser, "frozen").await;
        assert_eq!(evaluate(&browser, "1 + 1").await, Some(json!(2)));
        assert_eq!(
            evaluate(&browser, TIMER).await,
            None,
            "a frozen page runs a timer"
        );

        set_state(&browser, "active").await;
        let state = evaluate(&browser, "document.visibilityState").await;
        assert_eq!(
            state,
            Some(json!("hidden")),
            "active again, the page is shown"
        );
        assert_eq!(evaluate(&browser, FRAME).await, None, "a frame runs again");
        browser.close().await;
    });
}
