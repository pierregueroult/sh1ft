//! The CDP client against the real Chromium shipped with sh1ft.

mod support;

use serde_json::json;
use sh1ft_browser::{BrowserError, Cdp};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// `SH1FT_CHROMIUM`, else the release `cargo xtask chromium` unpacked for the pinned tag.
fn chromium() -> PathBuf {
    if let Some(path) = std::env::var_os("SH1FT_CHROMIUM") {
        return PathBuf::from(path);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pin =
        std::fs::read_to_string(root.join("xtask/chromium.toml")).expect("xtask/chromium.toml");
    let tag = pin
        .lines()
        .find_map(|line| line.strip_prefix("tag = \"")?.strip_suffix('"'))
        .expect("a tag line in xtask/chromium.toml");
    let exe = root.join(format!(
        "target/chromium/{tag}/Chromium.app/Contents/MacOS/Chromium"
    ));
    assert!(
        exe.is_file(),
        "no Chromium at {}: run cargo xtask chromium",
        exe.display()
    );
    exe
}

/// A fresh 0700 profile under target/, removed when the test ends.
struct Profile(PathBuf);

impl Profile {
    fn new(test: &str) -> Profile {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("profile");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
        Profile(dir)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A Chromium still exiting would write the folder back after its removal.
        wait_until_gone(&self.0, Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Pids whose command line names the profile.
fn processes_of(profile: &Path) -> String {
    let out = Command::new("pgrep")
        .arg("-f")
        .arg(profile)
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn wait_until_gone(profile: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if processes_of(profile).is_empty() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    processes_of(profile).is_empty()
}

async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> T {
    smol::future::or(future, async {
        smol::Timer::after(limit).await;
        panic!("nothing within {limit:?}")
    })
    .await
}

#[test]
fn chromium_answers_on_the_pipe() {
    let profile = Profile::new("answers");
    smol::block_on(async {
        let (cdp, _child) =
            Cdp::launch(&chromium(), &profile.0, support::no_record()).expect("launch");
        let version = within(
            Duration::from_secs(20),
            cdp.call(None, "Browser.getVersion", json!({})),
        )
        .await
        .expect("getVersion");
        assert!(
            version["product"].as_str().is_some_and(|p| !p.is_empty()),
            "{version}"
        );
    });
}

#[test]
fn no_tcp_listener() {
    let profile = Profile::new("listener");
    smol::block_on(async {
        let (cdp, child) =
            Cdp::launch(&chromium(), &profile.0, support::no_record()).expect("launch");
        within(
            Duration::from_secs(20),
            cdp.call(None, "Browser.getVersion", json!({})),
        )
        .await
        .expect("getVersion");
        smol::Timer::after(Duration::from_secs(1)).await;
        let group = Command::new("ps")
            .args(["-o", "pid=", "-g", &child.id().to_string()])
            .output()
            .expect("ps");
        assert!(
            String::from_utf8_lossy(&group.stdout).lines().count() > 1,
            "Chromium's helpers share its process group"
        );
        let out = Command::new("lsof")
            .args(["-a", "-g", &child.id().to_string(), "-iTCP", "-sTCP:LISTEN"])
            .output()
            .expect("lsof");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "",
            "a TCP listener in Chromium's group"
        );
        // lsof exits 1 when nothing matches; a usage or runtime error also writes to stderr.
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "lsof failed");
        assert_eq!(out.status.code(), Some(1), "lsof found nothing, or failed");
    });
}

#[test]
fn dropping_cdp_ends_chromium() {
    let profile = Profile::new("drop");
    smol::block_on(async {
        let (cdp, child) =
            Cdp::launch(&chromium(), &profile.0, support::no_record()).expect("launch");
        within(
            Duration::from_secs(20),
            cdp.call(None, "Browser.getVersion", json!({})),
        )
        .await
        .expect("getVersion");
        assert!(!processes_of(&profile.0).is_empty());
        drop(cdp);
        assert!(
            wait_until_gone(&profile.0, Duration::from_secs(5)),
            "Chromium outlived its pipe"
        );
        drop(child);
    });
}

#[test]
fn dropping_the_child_kills_chromium() {
    let profile = Profile::new("child");
    smol::block_on(async {
        let (cdp, child) =
            Cdp::launch(&chromium(), &profile.0, support::no_record()).expect("launch");
        within(
            Duration::from_secs(20),
            cdp.call(None, "Browser.getVersion", json!({})),
        )
        .await
        .expect("getVersion");
        drop(child);
        assert!(
            wait_until_gone(&profile.0, Duration::from_secs(5)),
            "Chromium outlived its child handle"
        );
    });
}

#[test]
fn a_killed_chromium_fails_the_call_in_flight() {
    let profile = Profile::new("killed");
    smol::block_on(async {
        let (cdp, child) =
            Cdp::launch(&chromium(), &profile.0, support::no_record()).expect("launch");
        let limit = Duration::from_secs(20);
        let targets = within(limit, cdp.call(None, "Target.getTargets", json!({})))
            .await
            .expect("targets");
        let page = targets["targetInfos"]
            .as_array()
            .and_then(|all| all.iter().find(|t| t["type"] == "page"))
            .and_then(|t| t["targetId"].as_str())
            .expect("the blank page")
            .to_owned();
        let attached = within(
            limit,
            cdp.call(
                None,
                "Target.attachToTarget",
                json!({"targetId": page, "flatten": true}),
            ),
        )
        .await
        .expect("attach");
        let session = attached["sessionId"].as_str().expect("session").to_owned();
        let slow = smol::spawn(cdp.call(
            Some(&session),
            "Runtime.evaluate",
            json!({"expression": "new Promise(r => setTimeout(r, 10000))", "awaitPromise": true}),
        ));
        smol::Timer::after(Duration::from_millis(500)).await;
        let killed = Command::new("kill")
            .args(["-9", &child.id().to_string()])
            .status()
            .expect("kill");
        assert!(killed.success());
        let started = Instant::now();
        assert_eq!(within(limit, slow).await, Err(BrowserError::Closed));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "Closed came late: {:?}",
            started.elapsed()
        );
        drop(child);
        assert!(wait_until_gone(&profile.0, Duration::from_secs(5)));
    });
}
