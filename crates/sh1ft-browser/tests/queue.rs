//! The browser's one queue on the real Chromium: an agent holds it only while it sends, two
//! agents of one task both finish, and closing ends every waiter.

mod support;

use sh1ft_browser::{Browser, BrowserError, OwnerInput};
use std::time::{Duration, Instant};
use support::{Profile, Server, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);

/// The owner's inputs during an agent's goto to `url`, which takes about 2 s: each must pass
/// within 50 ms, so the agent holds the slot only while its command is written.
async fn owner_passes_during(browser: &Browser, url: &str, title: &str) {
    let page = browser.page();
    let agent = page.goto(url, TIMEOUT);
    let owner = async {
        smol::Timer::after(Duration::from_millis(500)).await;
        let mut slowest = Duration::ZERO;
        for step in 0..10 {
            let started = Instant::now();
            let x = f64::from(step) * 10.0;
            page.input(OwnerInput::MouseMove { x, y: 10.0 })
                .await
                .expect("owner input");
            slowest = slowest.max(started.elapsed());
            smol::Timer::after(Duration::from_millis(100)).await;
        }
        slowest
    };
    let started = Instant::now();
    let (info, slowest) = smol::future::zip(agent, owner).await;
    let info = info.expect("goto");
    assert!(
        started.elapsed() >= Duration::from_millis(1500),
        "{url} came too early to test anything"
    );
    assert_eq!(info.title, title);
    assert!(
        slowest < Duration::from_millis(50),
        "{url}: the owner waited {slowest:?} behind the agent"
    );
}

#[test]
fn an_agent_waiting_for_load_holds_no_slot() {
    let profile = Profile::new("queue-late");
    smol::block_on(async {
        let browser = start(&profile).await;
        // Refused for 2 s: the retries.
        let refusing = Server::start_after(Duration::from_secs(2));
        owner_passes_during(&browser, &refusing.url("/index.html"), "Brumelonde").await;
        let server = Server::start();
        // Headers after 2 s: `Page.navigate` answers only once the response commits.
        owner_passes_during(&browser, &server.url("/late/index.html"), "Brumelonde").await;
        // An image served after 2 s: the wait for `load`.
        let late_load = server.url("/late-load.html");
        owner_passes_during(&browser, &late_load, "Brumelonde - lent à charger").await;
        browser.close().await;
    });
}

#[test]
fn two_agents_from_one_task_both_finish() {
    let profile = Profile::new("queue-two");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        let (one, two) = (server.url("/index.html"), server.url("/title.html"));
        let first = page.goto(&one, TIMEOUT);
        let second = page.goto(&two, TIMEOUT);
        let (first, second) =
            within(Duration::from_secs(15), smol::future::zip(first, second)).await;
        // Neither answers for the other: the first is told what replaced it, never a timeout.
        assert_eq!(
            first,
            Err(BrowserError::Refused(format!(
                "another navigation replaced this one: {two}"
            )))
        );
        let second = second.expect("the second goto returns");
        assert_eq!(second.url, two);
        assert_eq!(second.title, "Brumelonde - Chambres");
        assert_eq!(
            page.info().await.expect("info").url,
            two,
            "the page ends on the second one's URL"
        );
        browser.close().await;
    });
}

#[test]
fn closing_ends_a_queued_agent_and_owner_at_once() {
    let profile = Profile::new("queue-close");
    smol::block_on(async {
        let browser = start(&profile).await;
        let held = browser.queue().owner().await.expect("free slot");
        let waiting = async {
            let answers = smol::future::zip(browser.queue().agent(), browser.queue().owner()).await;
            (answers, Instant::now())
        };
        let closing = async {
            smol::Timer::after(Duration::from_millis(200)).await;
            let started = Instant::now();
            browser.close().await;
            started
        };
        let (((agent, owner), answered), started) =
            within(Duration::from_secs(10), smol::future::zip(waiting, closing)).await;
        assert!(matches!(agent, Err(BrowserError::Closed)));
        assert!(matches!(owner, Err(BrowserError::Closed)));
        let late = answered.duration_since(started);
        assert!(
            late < Duration::from_millis(50),
            "the waiters answered {late:?} after close began"
        );
        drop(held);
    });
}
