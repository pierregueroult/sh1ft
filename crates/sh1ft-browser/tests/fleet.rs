//! Ending a task browser on the real Chromium: a normal end deletes the profile, a crash keeps
//! it for the restart.

mod support;

use sh1ft_browser::fleet::{Ending, end, profile_dir};
use sh1ft_browser::{Browser, TaskRecord, Viewport};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{Profile, Server, chromium, evaluate, within};

const TIMEOUT: Duration = Duration::from_secs(10);
/// A task key as the window makes them: 16 lowercase hex characters.
const TASK: &str = "b0e1ed0e5a1c0de5";

async fn start_on(profile: &Path) -> Browser {
    let counters = profile.with_file_name("counters.json");
    within(
        Duration::from_secs(30),
        Browser::start(
            &chromium(),
            profile,
            Viewport::DEFAULT,
            Arc::new(TaskRecord::open(counters)),
        ),
    )
    .await
    .expect("start")
}

fn running(profile: &Path) -> bool {
    let out = Command::new("pgrep")
        .arg("-f")
        .arg(profile)
        .output()
        .expect("pgrep");
    !out.stdout.is_empty()
}

#[test]
fn a_normal_end_deletes_the_profile() {
    let run = Profile::new("fleet-normal");
    let profile = profile_dir(&run.0, TASK).expect("task key");
    smol::block_on(async {
        let browser = start_on(&profile).await;
        assert!(profile.is_dir());
        assert!(!browser.exited());

        within(
            Duration::from_secs(20),
            end(&browser, Ending::Normal, &profile),
        )
        .await;

        assert!(browser.exited());
        assert!(!running(&profile), "no Chromium left on the profile");
        assert!(
            std::fs::symlink_metadata(&profile).is_err(),
            "the profile is deleted"
        );
    });
}

/// The idle stop and the eviction end a live browser as a crash: `Browser.close` writes the
/// cookies out, so one set just before is there at the restart, with no wait for Chromium's
/// own timer.
#[test]
fn an_idle_stop_keeps_the_cookie_at_once() {
    let run = Profile::new("fleet-idle");
    let profile = profile_dir(&run.0, TASK).expect("task key");
    let server = Server::start();
    let url = server.url("/index.html");
    smol::block_on(async {
        let browser = start_on(&profile).await;
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        evaluate(
            &browser,
            "document.cookie = 'brumelonde=idle; max-age=3600; path=/'",
        )
        .await;
        // The page hands the cookie to the browser's store asynchronously.
        wait_for_cookie_in_store(&browser).await;

        within(
            Duration::from_secs(20),
            end(&browser, Ending::Crash, &profile),
        )
        .await;
        assert!(browser.exited());
        assert!(profile.is_dir(), "the idle stop keeps the profile");
        assert!(!running(&profile), "no Chromium left on the profile");

        let restarted = start_on(&profile).await;
        restarted.page().goto(&url, TIMEOUT).await.expect("goto");
        let cookie = evaluate(&restarted, "document.cookie").await;
        assert_eq!(cookie, "brumelonde=idle");
        within(
            Duration::from_secs(20),
            end(&restarted, Ending::Normal, &profile),
        )
        .await;
        assert!(std::fs::symlink_metadata(&profile).is_err());
    });
}

/// Chromium writes cookies to disk on a timer of its own: the test waits for the cookie to be
/// on disk before the kill, so it checks that a crash keeps the profile, not that timer.
#[test]
fn a_crash_keeps_the_cookie() {
    let run = Profile::new("fleet-crash");
    let profile = profile_dir(&run.0, TASK).expect("task key");
    let server = Server::start();
    let url = server.url("/index.html");
    smol::block_on(async {
        let browser = start_on(&profile).await;
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        evaluate(
            &browser,
            "document.cookie = 'brumelonde=open; max-age=3600; path=/'",
        )
        .await;
        wait_for_cookie_on_disk(&profile, Duration::from_secs(60)).await;

        let killed = Command::new("kill")
            .args(["-9", &browser.pid().to_string()])
            .status()
            .expect("kill");
        assert!(killed.success());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !browser.exited() {
            assert!(Instant::now() < deadline, "Chromium survived kill -9");
            smol::Timer::after(Duration::from_millis(50)).await;
        }

        within(
            Duration::from_secs(20),
            end(&browser, Ending::Crash, &profile),
        )
        .await;
        assert!(profile.is_dir(), "a crash keeps the profile");
        assert!(!running(&profile), "no helper outlived the crash");

        let restarted = start_on(&profile).await;
        restarted.page().goto(&url, TIMEOUT).await.expect("goto");
        let cookie = evaluate(&restarted, "document.cookie").await;
        assert_eq!(cookie, "brumelonde=open");
        within(
            Duration::from_secs(20),
            end(&restarted, Ending::Normal, &profile),
        )
        .await;
        assert!(std::fs::symlink_metadata(&profile).is_err());
    });
}

/// Polls the profile's cookie database, its journal included, for the cookie's name (the value
/// is stored encrypted).
async fn wait_for_cookie_on_disk(profile: &Path, limit: Duration) {
    let deadline = Instant::now() + limit;
    loop {
        let found = std::fs::read_dir(profile.join("Default"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("Cookies"))
            .filter_map(|entry| std::fs::read(entry.path()).ok())
            .any(|bytes| bytes.windows(10).any(|w| w == b"brumelonde"));
        if found {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the cookie never reached the disk"
        );
        smol::Timer::after(Duration::from_millis(250)).await;
    }
}

/// Polls the browser's cookie store (not the disk) until it holds the cookie.
async fn wait_for_cookie_in_store(browser: &Browser) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let reply = browser
            .cdp()
            .call(None, "Storage.getCookies", serde_json::json!({}))
            .await
            .expect("Storage.getCookies");
        let stored = reply["cookies"]
            .as_array()
            .is_some_and(|all| all.iter().any(|c| c["name"] == "brumelonde"));
        if stored {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the cookie never reached the store"
        );
        smol::Timer::after(Duration::from_millis(50)).await;
    }
}
