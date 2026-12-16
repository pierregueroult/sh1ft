//! The bundled herdr-core: where it lives, starting it, and adopting an older one.

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures::future::{self, Either};
use sh1ft_hc::Client;

pub const SESSION: &str = "sh1ft";
/// `sun_path` minus its terminating NUL on macOS.
const SOCKET_MAX: usize = 103;
/// What herdr-core adds to the socket name for its holders (`hc.holder.<id>.sock`).
const HOLDER_EXTRA: usize = ".holder.".len() + 8 + ".sock".len();
const LOGIN_ENV_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an older core may take to hand its programs over and exit.
const RESTART_TIMEOUT: Duration = Duration::from_secs(30);
const HELPER: &str = "../Helpers/Herdr Core.app/Contents/MacOS/herdr-core";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorePaths {
    /// App data: `~/Library/Application Support/sh1ft`.
    pub root: PathBuf,
    pub socket: PathBuf,
    pub session: String,
}

impl CorePaths {
    /// The socket goes under `root/run`, or under `tmpdir` when the holder sockets beside it
    /// would pass the platform limit (long user names).
    pub fn new(home: &Path, tmpdir: &Path) -> CorePaths {
        let root = home.join("Library/Application Support/sh1ft");
        let mut socket = root.join("run/hc.sock");
        if socket.as_os_str().len() + HOLDER_EXTRA > SOCKET_MAX {
            socket = tmpdir.join(format!("sh1ft-{}", uid())).join("hc.sock");
        }
        CorePaths {
            root,
            socket,
            session: SESSION.to_owned(),
        }
    }

    /// For this user: home from `HOME`, the fallback under the per-user temporary folder.
    pub fn for_user() -> Result<CorePaths> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(CorePaths::new(Path::new(&home), &user_temp_dir()?))
    }
}

unsafe extern "C" {
    fn getuid() -> u32;
    fn confstr(name: c_int, buf: *mut c_char, len: usize) -> usize;
}

/// `_CS_DARWIN_USER_TEMP_DIR` from `<unistd.h>`.
const CS_DARWIN_USER_TEMP_DIR: c_int = 65537;

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

/// The per-user temporary folder (`/var/folders/.../T`), never the shared `/tmp`.
fn user_temp_dir() -> Result<PathBuf> {
    let mut buf = vec![0 as c_char; 1024];
    // SAFETY: buf is writable for buf.len() bytes; confstr NUL-terminates what it writes.
    let len = unsafe { confstr(CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr(), buf.len()) };
    if len == 0 || len > buf.len() {
        bail!("no per-user temporary folder");
    }
    // SAFETY: confstr wrote a NUL-terminated string into buf.
    let dir = unsafe { CStr::from_ptr(buf.as_ptr()) };
    Ok(PathBuf::from(dir.to_str()?))
}

/// Creates the socket folder (mode 0700) if missing, then refuses it unless it is a real
/// folder owned by this user that no one else can enter.
pub(crate) fn socket_dir(dir: &Path) -> Result<()> {
    if std::fs::symlink_metadata(dir).is_err() {
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        bail!("{} is not a folder", dir.display());
    }
    if meta.uid() != uid() {
        bail!("{} belongs to another user", dir.display());
    }
    if meta.mode() & 0o077 != 0 {
        bail!("{} is open to other users", dir.display());
    }
    Ok(())
}

/// The user's login environment (`$SHELL -l -c 'env -0'`), so a core started from the Finder
/// gives shells the user's `PATH`. Falls back to this process's own after 5 s or on failure.
pub fn login_env(shell: &Path) -> HashMap<String, String> {
    let output = run_with_timeout(
        Command::new(shell).args(["-l", "-c", "/usr/bin/env -0"]),
        LOGIN_ENV_TIMEOUT,
    );
    let env: HashMap<String, String> = output
        .iter()
        .flat_map(|out| out.split(|&b| b == 0))
        .filter_map(|entry| {
            let entry = std::str::from_utf8(entry).ok()?;
            let (key, value) = entry.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect();
    if env.contains_key("PATH") {
        env
    } else {
        std::env::vars().collect()
    }
}

/// The environment the core starts with: the login one without `HC_*` and `HERDR_*`, which
/// belong to another core or to a herdr the user runs (a shell started inside herdr has them).
pub fn core_env(env: &HashMap<String, String>) -> HashMap<String, String> {
    env.iter()
        .filter(|(key, _)| !(key.starts_with("HC_") || key.starts_with("HERDR_")))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The bundled core: `SH1FT_HC_BIN`, else the helper app beside the executable.
pub fn hc_binary() -> Result<PathBuf> {
    if let Some(bin) = std::env::var_os("SH1FT_HC_BIN") {
        return Ok(PathBuf::from(bin));
    }
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("executable without a folder")?;
    Ok(dir.join(HELPER))
}

/// The version in `hc 0.1.23`; anything else is an error.
pub(crate) fn version_from(output: &str) -> Result<String> {
    match output.trim_end().strip_prefix("hc ") {
        Some(version) if !version.is_empty() => Ok(version.to_owned()),
        _ => bail!("unexpected version output {output:?}"),
    }
}

fn bundled_version(bin: &Path, env: &HashMap<String, String>) -> Result<String> {
    let out = run_with_timeout(
        Command::new(bin)
            .arg("--version")
            .env_clear()
            .envs(core_env(env)),
        VERSION_TIMEOUT,
    )
    .with_context(|| format!("{} --version", bin.display()))?;
    version_from(&String::from_utf8_lossy(&out))
}

/// Stdout of `command`, or None if it fails to start or outlives `timeout`.
fn run_with_timeout(command: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(timeout);
    let _ = child.kill();
    let status = child.wait().ok()?;
    let out = out.ok()?;
    status.success().then_some(out)
}

fn start(bin: &Path, paths: &CorePaths, env: &HashMap<String, String>) -> Result<()> {
    let out = Command::new(bin)
        .args(["server", "start"])
        .env_clear()
        .envs(core_env(env))
        .env("HC_SESSION", &paths.session)
        .env("HC_SOCKET", &paths.socket)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("starting {}", bin.display()))?;
    if !out.status.success() {
        bail!(
            "herdr-core server start: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// A connection to sh1ft's core running the bundled version. Starts the core if none answers.
/// An older (or newer) core hands its programs to a new one first: they keep running.
/// Blocking: run it off the UI thread.
pub async fn ensure_core(
    bin: &Path,
    paths: &CorePaths,
    env: &HashMap<String, String>,
) -> Result<Client> {
    let dir = paths.socket.parent().context("socket without a folder")?;
    socket_dir(dir)?;
    let client = match Client::connect(&paths.socket) {
        Ok(client) => client,
        Err(_) => {
            start(bin, paths, env)?;
            Client::connect(&paths.socket).context("connecting to the started core")?
        }
    };
    let bundled = bundled_version(bin, env)?;
    if client.hello().version == bundled {
        return Ok(client);
    }
    let running = client.hello().version.clone();
    client.server_restart().await?;
    let exited = client.closed();
    let timer = smol::Timer::after(RESTART_TIMEOUT);
    if let Either::Right(_) = future::select(Box::pin(exited), timer).await {
        bail!("the core {running} did not exit within {RESTART_TIMEOUT:?}");
    }
    drop(client);
    start(bin, paths, env)?;
    let client = Client::connect(&paths.socket).context("connecting to the restarted core")?;
    let bundled = bundled_version(bin, env)?;
    if client.hello().version != bundled {
        bail!(
            "the core answers {} after a restart, the app bundles {bundled}",
            client.hello().version
        );
    }
    Ok(client)
}

/// The marker a clean quit leaves in the run folder.
const CLEAN_QUIT: &str = "clean-quit";
/// How long a clean quit may take to stop the terminals and the core before sh1ft quits
/// anyway, leaving them as a crash would.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// sh1ft's private run folder: the one holding the core's socket.
pub fn run_dir(paths: &CorePaths) -> PathBuf {
    paths
        .socket
        .parent()
        .map_or_else(|| paths.root.join("run"), Path::to_path_buf)
}

/// Records that sh1ft quit cleanly: the next launch has no terminal to reattach.
pub fn mark_clean_quit(run: &Path) -> std::io::Result<()> {
    std::fs::write(run.join(CLEAN_QUIT), b"")
}

/// Whether the last run quit cleanly; removes the marker. No marker means it crashed or was
/// killed, and its terminals may still run in the core.
pub fn take_clean_quit(run: &Path) -> bool {
    std::fs::remove_file(run.join(CLEAN_QUIT)).is_ok()
}

/// Kills every terminal, removes it (`terminal.rm` takes only finished ones), then stops the
/// core and waits for it to exit. A kept terminal left in the core would get a new shell at its
/// next start.
pub async fn stop_everything(client: &Client) -> Result<()> {
    let terminals = client.list(true).await?;
    let stops = terminals.iter().map(|t| async move {
        if t.state != "finished" {
            gone_is_fine(client.kill(&t.address).await)?;
        }
        // The window removes the terminals it started as they finish: it may get there first.
        gone_is_fine(client.rm(&t.address).await)
    });
    for stopped in future::join_all(stops).await {
        stopped?;
    }
    client.server_stop().await?;
    // The core answers, then exits: done once it hangs up, so the next start finds no core.
    client.closed().await;
    Ok(())
}

/// A terminal already gone is what stopping it wanted.
fn gone_is_fine(result: Result<(), sh1ft_hc::HcError>) -> Result<(), sh1ft_hc::HcError> {
    match result {
        Err(sh1ft_hc::HcError::Rpc { kind, .. }) if kind == "not_found" => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    use super::*;

    #[test]
    fn short_home_uses_app_support() {
        let paths = CorePaths::new(Path::new("/Users/ana"), Path::new("/var/folders/x/T"));
        assert_eq!(
            paths.socket,
            Path::new("/Users/ana/Library/Application Support/sh1ft/run/hc.sock")
        );
        assert_eq!(
            paths.root,
            Path::new("/Users/ana/Library/Application Support/sh1ft")
        );
        assert_eq!(paths.session, "sh1ft");
    }

    /// Review Focus 1: a long user name pushes the holder socket past 103 bytes.
    #[test]
    fn long_home_falls_back_to_tmpdir() {
        let home = format!("/Users/{}", "a".repeat(83));
        assert_eq!(home.len(), 90);
        let tmp = Path::new("/var/folders/zz/abcdefghijklmnop/T");
        let paths = CorePaths::new(Path::new(&home), tmp);
        assert!(paths.socket.starts_with(tmp), "{:?}", paths.socket);
        let holder = paths.socket.as_os_str().len() + ".holder.".len() + 8 + ".sock".len();
        assert!(holder <= 103, "{holder}");
        assert!(paths.root.starts_with(&home), "app data stays under home");
    }

    #[test]
    fn clean_quit_marker_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!take_clean_quit(tmp.path()), "no marker yet");
        mark_clean_quit(tmp.path()).unwrap();
        assert!(take_clean_quit(tmp.path()), "the marker is there");
        assert!(!take_clean_quit(tmp.path()), "taking it removed it");
    }

    #[test]
    fn run_dir_holds_the_socket() {
        let paths = CorePaths::new(Path::new("/Users/ana"), Path::new("/var/folders/x/T"));
        assert_eq!(
            run_dir(&paths),
            Path::new("/Users/ana/Library/Application Support/sh1ft/run")
        );
    }

    #[test]
    fn bundled_version_strips_prefix() {
        assert_eq!(version_from("hc 0.1.23\n").unwrap(), "0.1.23");
        assert!(version_from("0.1.23").is_err());
    }

    #[test]
    fn fallback_dir_owned_and_private() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = tmp.path().join("fresh");
        socket_dir(&fresh).unwrap();
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        let open = tmp.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(socket_dir(&open).is_err(), "group or world access refused");

        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&fresh, &link).unwrap();
        assert!(socket_dir(&link).is_err(), "a symlink refused");
    }

    #[test]
    fn user_temp_dir_is_private_to_the_user() {
        let dir = user_temp_dir().unwrap();
        assert!(
            dir.starts_with("/var/folders") || dir.starts_with("/private/var/folders"),
            "{dir:?}"
        );
        let meta = std::fs::metadata(&dir).unwrap();
        assert_eq!(meta.mode() & 0o077, 0, "{dir:?}");
    }

    #[test]
    fn login_env_reads_the_shell() {
        let env = login_env(Path::new("/bin/sh"));
        assert!(env.contains_key("PATH"));
    }

    #[test]
    fn login_env_falls_back_when_the_shell_hangs() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("slow-shell");
        std::fs::write(&shell, "#!/bin/sh\n/bin/sleep 30\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let start = std::time::Instant::now();
        let env = login_env(&shell);
        assert!(start.elapsed() < std::time::Duration::from_secs(8));
        assert_eq!(env, std::env::vars().collect());
    }
}
