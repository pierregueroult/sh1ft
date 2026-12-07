//! The app's core lifecycle against a real, isolated herdr-core.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::executor::block_on;
use sh1ft::core::{CorePaths, ensure_core};
use sh1ft_hc::{AttachRequest, Client, RunRequest, StreamEvent};

static NEXT: AtomicU32 = AtomicU32::new(0);

fn hc_bin() -> PathBuf {
    std::env::var_os("SH1FT_TEST_HC_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/herdr-core/bin/herdr-core")
        })
}

/// Paths and environment of a core of its own, stopped on drop.
struct Isolated {
    dir: tempfile::TempDir,
    paths: CorePaths,
    env: HashMap<String, String>,
}

impl Isolated {
    fn new() -> Isolated {
        // Short base: the socket path must stay under 103 bytes.
        let dir = tempfile::Builder::new()
            .prefix("hc")
            .tempdir_in("/tmp")
            .unwrap();
        let mut paths = CorePaths::new(dir.path(), dir.path());
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        paths.session = format!("sh1ft-test-{}-{n}", std::process::id());
        let mut env: HashMap<String, String> = std::env::vars()
            .filter(|(k, _)| !k.starts_with("HC_") && !k.starts_with("HERDR_"))
            .collect();
        let state = dir.path().join("state");
        let config = dir.path().join("config");
        env.insert("XDG_STATE_HOME".into(), state.display().to_string());
        env.insert("XDG_CONFIG_HOME".into(), config.display().to_string());
        Isolated { dir, paths, env }
    }

    /// A stand-in for an older or newer bundled binary: `--version` answers from `versions`
    /// (one line per call, the last one repeated), anything else runs the real core.
    fn wrapper(&self, versions: &[&str]) -> PathBuf {
        let list = self.dir.path().join("versions");
        std::fs::write(&list, versions.join("\n") + "\n").unwrap();
        let path = self.dir.path().join("herdr-core-wrapper");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then\n\
               line=$(/usr/bin/head -n 1 '{list}')\n\
               rest=$(/usr/bin/tail -n +2 '{list}')\n\
               [ -n \"$rest\" ] && printf '%s\\n' \"$rest\" > '{list}'\n\
               printf '%s\\n' \"$line\"\n\
               exit 0\n\
             fi\n\
             exec '{real}' \"$@\"\n",
            list = list.display(),
            real = hc_bin().display(),
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = std::process::Command::new(hc_bin())
            .args(["server", "stop"])
            .env_clear()
            .envs(&self.env)
            .env("HC_SESSION", &self.paths.session)
            .env("HC_SOCKET", &self.paths.socket)
            .output();
    }
}

fn pid(client: &Client) -> u32 {
    block_on(client.server_status()).unwrap().pid
}

/// Attaches and reads until `marker` shows up on screen.
fn screen_shows(client: &Client, terminal: &str, marker: &str) {
    let req = AttachRequest {
        terminal: terminal.into(),
        cols: 80,
        rows: 24,
        history: 0,
    };
    let mut stream = block_on(client.attach(req)).unwrap();
    let start = Instant::now();
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains(marker) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no {marker}: {:?}",
            String::from_utf8_lossy(&seen)
        );
        match block_on(stream.output.next()) {
            Some(StreamEvent::Data(bytes)) => {
                stream.credit(bytes.len());
                seen.extend_from_slice(&bytes);
            }
            other => panic!("stream ended: {other:?}"),
        }
    }
}

#[test]
fn ensure_core_starts_then_reuses() {
    let iso = Isolated::new();
    let first = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let started = pid(&first);
    drop(first);
    let again = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    assert_eq!(pid(&again), started);
}

#[test]
fn version_mismatch_adopts_terminals() {
    let iso = Isolated::new();
    let old = block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap();
    let before = pid(&old);
    let req = RunRequest {
        // Computed, so the marker never appears as typed text.
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            "echo adopt-$((6 * 7)); exec /bin/cat".into(),
        ],
        name: Some("adopt".into()),
        ..RunRequest::default()
    };
    let terminal = block_on(old.run(req)).unwrap().address;
    screen_shows(&old, &terminal, "adopt-42");
    drop(old);

    let real = String::from_utf8(
        std::process::Command::new(hc_bin())
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let bin = iso.wrapper(&["hc 0.0.0", real.trim_end()]);
    let client = block_on(ensure_core(&bin, &iso.paths, &iso.env)).unwrap();
    assert_ne!(pid(&client), before, "a new core took over");
    let live = block_on(client.list(false)).unwrap();
    assert!(
        live.iter()
            .any(|t| t.address == terminal && t.state == "live"),
        "{live:?}"
    );
    screen_shows(&client, &terminal, "adopt-42");
}

#[test]
fn version_still_different_is_an_error() {
    let iso = Isolated::new();
    drop(block_on(ensure_core(&hc_bin(), &iso.paths, &iso.env)).unwrap());
    let bin = iso.wrapper(&["hc 0.0.0"]);
    let start = Instant::now();
    let result = block_on(ensure_core(&bin, &iso.paths, &iso.env));
    assert!(result.is_err(), "a core that stays different is an error");
    assert!(start.elapsed() < Duration::from_secs(60), "no restart loop");
}
