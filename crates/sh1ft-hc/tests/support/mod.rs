//! An isolated herdr-core for tests: own session, socket, state and config in a temp dir.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

pub fn hc_bin() -> PathBuf {
    std::env::var_os("SH1FT_TEST_HC_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/herdr-core/bin/herdr-core")
        })
}

pub struct IsolatedCore {
    dir: tempfile::TempDir,
    session: String,
}

impl IsolatedCore {
    pub fn start() -> IsolatedCore {
        // Short base: the socket path must stay under 103 bytes.
        let dir = tempfile::Builder::new()
            .prefix("hc")
            .tempdir_in("/tmp")
            .expect("temp dir");
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let session = format!("sh1ft-test-{}-{n}", std::process::id());
        let core = IsolatedCore { dir, session };
        let out = core.hc(&["server", "start"]);
        assert!(
            out.status.success(),
            "server start: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        core
    }

    pub fn socket(&self) -> PathBuf {
        self.dir.path().join("c.sock")
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// Environment that points `herdr-core` at this core.
    pub fn env(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("HC_SESSION", PathBuf::from(&self.session)),
            ("HC_SOCKET", self.socket()),
            ("XDG_STATE_HOME", self.dir.path().join("state")),
            ("XDG_CONFIG_HOME", self.dir.path().join("config")),
        ]
    }

    pub fn hc(&self, args: &[&str]) -> Output {
        Command::new(hc_bin())
            .args(args)
            .envs(self.env())
            .output()
            .expect("run herdr-core")
    }
}

impl Drop for IsolatedCore {
    fn drop(&mut self) {
        let _ = self.hc(&["server", "stop"]);
    }
}
