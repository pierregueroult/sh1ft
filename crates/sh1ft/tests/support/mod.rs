//! A core of its own for each test: own session, socket, state and config in a temp dir.
#![allow(dead_code)]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sh1ft::core::CorePaths;

static NEXT: AtomicU32 = AtomicU32::new(0);

pub fn hc_bin() -> PathBuf {
    std::env::var_os("SH1FT_TEST_HC_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/herdr-core/bin/herdr-core")
        })
}

/// Paths and environment of a core of its own, stopped on drop.
pub struct Isolated {
    pub dir: tempfile::TempDir,
    pub paths: CorePaths,
    pub env: HashMap<String, String>,
}

impl Isolated {
    pub fn new() -> Isolated {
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
    pub fn wrapper(&self, versions: &[&str]) -> PathBuf {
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
        // A test that failed halfway may leave a browser on a profile in this folder: only
        // processes this test started name it.
        let _ = std::process::Command::new("pkill")
            .arg("-KILL")
            .arg("-f")
            .arg(self.dir.path())
            .output();
        let _ = std::process::Command::new(hc_bin())
            .args(["server", "stop"])
            .env_clear()
            .envs(&self.env)
            .env("HC_SESSION", &self.paths.session)
            .env("HC_SOCKET", &self.paths.socket)
            .output();
    }
}

impl Isolated {
    /// `herdr-core <args>` against this core.
    pub fn hc(&self, args: &[&str]) -> std::process::Output {
        std::process::Command::new(hc_bin())
            .args(args)
            .env_clear()
            .envs(&self.env)
            .env("HC_SESSION", &self.paths.session)
            .env("HC_SOCKET", &self.paths.socket)
            .output()
            .unwrap()
    }
}

/// `SH1FT_CHROMIUM`, else the release `cargo xtask chromium` unpacked for the pinned tag.
pub fn chromium() -> PathBuf {
    if let Some(path) = std::env::var_os("SH1FT_CHROMIUM") {
        return PathBuf::from(path);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pin = std::fs::read_to_string(root.join("xtask/chromium.toml")).unwrap();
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

/// Pids whose command line names `dir`: the Chromium processes on a profile.
pub fn processes_on(dir: &Path) -> String {
    let out = std::process::Command::new("pgrep")
        .arg("-f")
        .arg(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}
