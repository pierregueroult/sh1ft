//! The browser's one queue on the real Chromium: an agent holds it only while it sends, two
//! agents of one task both finish, and closing ends every waiter.

mod support;

use sh1ft_browser::{Browser, BrowserError, OwnerInput};
use std::future::Future;
use std::time::{Duration, Instant};
use support::{Profile, Server, start, within};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Ten owner's inputs while `agent` runs, the first after `first`, then every `every`: the
/// agent's answer and the slowest input.
async fn owner_inputs_during<T>(
    browser: &Browser,
    agent: impl Future<Output = T>,
    first: Duration,
    every: Duration,
) -> (T, Duration) {
    let page = browser.page();
    let owner = async {
        smol::Timer::after(first).await;
        let mut slowest = Duration::ZERO;
        for step in 0..10 {
            let started = Instant::now();
            let x = f64::from(step) * 10.0;
            page.input(OwnerInput::MouseMove { x, y: 10.0 })
                .await
                .expect("owner input");
            slowest = slowest.max(started.elapsed());
            smol::Timer::after(every).await;
        }
        slowest
    };
    smol::future::zip(agent, owner).await
}

/// The owner's inputs during an agent's goto to `url`, which takes about 2 s: each must pass
/// within 50 ms, so the agent holds the slot only while its command is written.
async fn owner_passes_during(browser: &Browser, url: &str, title: &str) {
    let agent = browser.page().goto(url, TIMEOUT);
    let started = Instant::now();
    let (info, slowest) = owner_inputs_during(
        browser,
        agent,
        Duration::from_millis(500),
        Duration::from_millis(100),
    )
    .await;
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

/// An eval whose promise settles after 2 s: Chromium answers it only then, and the owner's
/// inputs pass meanwhile.
#[test]
fn an_agent_waiting_for_an_eval_holds_no_slot() {
    let profile = Profile::new("queue-eval");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        let js = "new Promise(r => setTimeout(() => r(1), 2000))";
        let agent = page.eval(js, None, TIMEOUT);
        let started = Instant::now();
        let (value, slowest) = owner_inputs_during(
            &browser,
            agent,
            Duration::from_millis(300),
            Duration::from_millis(100),
        )
        .await;
        assert_eq!(value.expect("eval"), "1");
        assert!(started.elapsed() >= Duration::from_millis(1900));
        assert!(
            slowest < Duration::from_millis(50),
            "the owner waited {slowest:?} behind the eval"
        );
        browser.close().await;
    });
}

/// An element shot of a 1200 x 780 patterned block, which Chromium takes about 0.5 s to
/// capture and encode (measured): the owner's inputs pass meanwhile. The block fits the
/// viewport: a capture beyond it makes Chromium itself hold input back for as long (measured
/// 450 ms on a raw call, with no slot involved).
#[test]
fn an_agent_waiting_for_an_element_shot_holds_no_slot() {
    let profile = Profile::new("queue-element-shot");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/heavy.html"), TIMEOUT)
            .await
            .expect("goto");
        let agent = page.element_screenshot("#plan", TIMEOUT);
        let started = Instant::now();
        let (shot, slowest) = owner_inputs_during(
            &browser,
            agent,
            Duration::from_millis(50),
            Duration::from_millis(40),
        )
        .await;
        shot.expect("element shot");
        assert!(
            started.elapsed() >= Duration::from_millis(500),
            "the capture came too early to test anything"
        );
        assert!(
            slowest < Duration::from_millis(50),
            "the owner waited {slowest:?} behind the element shot"
        );
        browser.close().await;
    });
}

/// A resize sent while the page's main thread is busy for 2 s: Chromium answers the override
/// only then, and the owner's slot is free meanwhile. The slot is taken from the queue itself:
/// an input would wait on the busy page whoever held the slot.
#[test]
fn an_agent_waiting_for_a_resize_holds_no_slot() {
    let profile = Profile::new("queue-resize");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/index.html"), TIMEOUT)
            .await
            .expect("goto");
        let busy =
            "setTimeout(() => { const t = Date.now(); while (Date.now() - t < 2000) {} }, 100)";
        page.eval(busy, None, TIMEOUT).await.expect("eval");
        smol::Timer::after(Duration::from_millis(300)).await;
        let started = Instant::now();
        let agent = page.resize(1000, 700);
        let owner = async {
            smol::Timer::after(Duration::from_millis(300)).await;
            let asked = Instant::now();
            let slot = browser.queue().owner().await.expect("owner slot");
            let waited = asked.elapsed();
            drop(slot);
            waited
        };
        let (resized, waited) = smol::future::zip(agent, owner).await;
        resized.expect("resize");
        assert!(
            started.elapsed() >= Duration::from_millis(1000),
            "the resize came too early to test anything: {:?}",
            started.elapsed()
        );
        assert!(
            waited < Duration::from_millis(50),
            "the owner waited {waited:?} behind the resize"
        );
        browser.close().await;
    });
}

/// A full snapshot of 5,000 rows, which Chromium takes about 0.5 s to compute (each of its
/// calls goes through `Page::queued`): the owner's slot is free all along. Taken from the queue
/// itself, as for the resize: an input would wait on the busy page whoever held the slot.
#[test]
fn an_agent_waiting_for_a_snapshot_holds_no_slot() {
    let profile = Profile::new("queue-snapshot");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let page = browser.page();
        page.goto(&server.url("/rows.html"), TIMEOUT)
            .await
            .expect("goto");
        let started = Instant::now();
        let agent = page.snapshot(None, None, TIMEOUT);
        let owner = async {
            let mut slowest = Duration::ZERO;
            let mut asked = 0;
            smol::Timer::after(Duration::from_millis(20)).await;
            while started.elapsed() < Duration::from_millis(400) {
                let at = Instant::now();
                let slot = browser.queue().owner().await.expect("owner slot");
                slowest = slowest.max(at.elapsed());
                drop(slot);
                asked += 1;
                smol::Timer::after(Duration::from_millis(10)).await;
            }
            (slowest, asked)
        };
        let (yaml, (slowest, asked)) = smol::future::zip(agent, owner).await;
        assert!(
            yaml.expect("snapshot").contains("row"),
            "a snapshot of the rows"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(400),
            "the snapshot came too early to test anything: {:?}",
            started.elapsed()
        );
        assert!(asked >= 10, "the owner asked only {asked} times");
        assert!(
            slowest < Duration::from_millis(50),
            "the owner waited {slowest:?} behind the snapshot"
        );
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
