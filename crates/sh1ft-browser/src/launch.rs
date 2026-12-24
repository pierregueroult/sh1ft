//! Finding Chromium and starting it on the pipe.

use crate::BrowserError;
use smol::process::{Child, Stdio};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Flags from the design's security list; `--remote-debugging-port`, `--no-sandbox` and
/// `--ignore-certificate-errors` are never passed.
const FLAGS: [&str; 6] = [
    "--headless",
    "--remote-debugging-pipe",
    "--use-mock-keychain",
    "--no-first-run",
    "--no-default-browser-check",
    "--force-device-scale-factor=2",
];

/// The only variables Chromium inherits; the app's own (`SH1FT_*`, `HC_*`) never reach it.
const KEPT_ENV: [&str; 4] = ["HOME", "PATH", "TMPDIR", "LANG"];

/// The Chromium inside the app bundle; `SH1FT_CHROMIUM` overrides it in debug builds only.
pub fn locate() -> Result<PathBuf, BrowserError> {
    if cfg!(debug_assertions)
        && let Some(path) = std::env::var_os("SH1FT_CHROMIUM")
    {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().map_err(|e| BrowserError::Launch(e.to_string()))?;
    let dir = exe
        .parent()
        .ok_or_else(|| BrowserError::Launch(format!("{} has no folder", exe.display())))?;
    let chromium = dir.join("../Helpers/Chromium.app/Contents/MacOS/Chromium");
    if !chromium.is_file() {
        return Err(BrowserError::Launch(format!(
            "no Chromium at {}",
            chromium.display()
        )));
    }
    Ok(chromium)
}

/// The command line: the fixed flags, the profile, then a blank first page.
pub fn args(profile: &Path) -> Vec<String> {
    FLAGS
        .iter()
        .map(|flag| (*flag).to_owned())
        .chain([
            format!("--user-data-dir={}", profile.display()),
            "about:blank".to_owned(),
        ])
        .collect()
}

/// Held from the creation of the pipes until the child's ends are closed in the parent, so two
/// launches never inherit each other's pipes (macOS has no `pipe2`, so a new pipe is not
/// close-on-exec at birth).
static SPAWNING: Mutex<()> = Mutex::new(());

/// Starts Chromium with fd 3 reading our commands and fd 4 writing its messages back.
/// Returns the child (killed on drop), then our ends: the reader of fd 4 and the writer to fd 3.
pub(crate) fn spawn(exe: &Path, profile: &Path) -> Result<(Child, File, File), BrowserError> {
    let launch = |e: std::io::Error| BrowserError::Launch(e.to_string());
    let _spawning = SPAWNING.lock().unwrap_or_else(PoisonError::into_inner);
    let commands = pipe().map_err(launch)?;
    let messages = pipe().map_err(launch)?;
    let child_in = commands.read.as_raw_fd();
    let child_out = messages.write.as_raw_fd();

    let mut command = std::process::Command::new(exe);
    command.args(args(profile)).env_clear();
    for name in KEPT_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // SAFETY: only async-signal-safe calls between fork and exec. Both descriptors sit at 10
    // or above, so placing one on 3 or 4 never clobbers the other; `dup2` clears close-on-exec
    // on the copies only.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(child_in, 3) < 0 || libc::dup2(child_out, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Its own process group: Chromium's helpers can be found and checked together.
            if libc::setpgid(0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = smol::process::Command::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(launch)?;
    // The child holds its own copies: ours must close, or fd 4 never reports Chromium's end.
    drop(commands.read);
    drop(messages.write);
    Ok((child, File::from(messages.read), File::from(commands.write)))
}

/// A pipe whose two ends are close-on-exec and numbered 10 or above.
struct Pipe {
    read: OwnedFd,
    write: OwnedFd,
    /// The descriptors `pipe` first returned, kept open (close-on-exec) until the spawn returns:
    /// a low number our pipe took stays taken, so the spawn's own exec-status pipe never lands
    /// on 3 or 4, where `pre_exec` would replace it and an exec failure would read as success.
    _reserved: [OwnedFd; 2],
}

/// macOS has no `pipe2`, so the two ends are made close-on-exec by `fcntl` after `pipe` returns.
/// In between, a spawn on another thread of the app (git, glab) inherits them: `SPAWNING` only
/// serializes our own launches. Such a child would hold Chromium's pipe open, and a Chromium
/// that died would not read as gone until that child exits too. The window is a few system
/// calls long; accepted on macOS. The Linux port takes `pipe2(O_CLOEXEC)`, which has none.
fn pipe() -> std::io::Result<Pipe> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors `pipe` writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `pipe` just returned these descriptors and nothing else owns them.
    let low = unsafe { [OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])] };
    for fd in &low {
        // SAFETY: `fd` is open; `F_SETFD` only sets its descriptor flags.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(Pipe {
        read: above_ten(&low[0])?,
        write: above_ten(&low[1])?,
        _reserved: low,
    })
}

fn above_ten(fd: &OwnedFd) -> std::io::Result<OwnedFd> {
    // SAFETY: `fd` is open; `F_DUPFD_CLOEXEC` returns a new descriptor or -1.
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if copy < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `copy` is a fresh descriptor owned by nobody else.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// macOS no longer shows another process's environment (`ps eww`, `KERN_PROCARGS2`), so a
    /// stand-in for Chromium records the names it was started with.
    #[test]
    fn chromium_gets_a_cleared_environment() {
        assert!(
            std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
            "cargo sets CARGO_* for tests"
        );
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("environment-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
        let stand_in = dir.join("chromium");
        std::fs::write(
            &stand_in,
            "#!/bin/sh\nenv | cut -d= -f1 > \"$(dirname \"$0\")/names\"\n",
        )
        .expect("stand-in");
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o700)).expect("0700");

        let (mut child, _, _) = spawn(&stand_in, &dir).expect("spawn");
        let status = smol::block_on(child.status()).expect("status");
        let names = std::fs::read_to_string(dir.join("names")).expect("names");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(status.success());
        // `sh` itself adds PWD, SHLVL and `_`.
        let unexpected: Vec<&str> = names
            .lines()
            .filter(|name| !KEPT_ENV.contains(name) && !["PWD", "SHLVL", "_"].contains(name))
            .collect();
        assert!(
            unexpected.is_empty(),
            "leaked into Chromium: {unexpected:?}"
        );
        assert!(names.lines().any(|name| name == "PATH"));
    }

    #[test]
    fn args_never_open_a_port() {
        let profile = Path::new("/tmp/Hôtel Brumelonde/profile");
        let args = args(profile);
        assert!(args.iter().any(|a| a == "--remote-debugging-pipe"));
        assert!(
            args.iter()
                .any(|a| a == "--user-data-dir=/tmp/Hôtel Brumelonde/profile")
        );
        for forbidden in [
            "--remote-debugging-port",
            "--no-sandbox",
            "--ignore-certificate-errors",
        ] {
            assert!(
                !args.iter().any(|a| a.starts_with(forbidden)),
                "{forbidden} must never be passed"
            );
        }
    }

    #[test]
    fn args_are_the_fixed_flags_then_a_blank_page() {
        let args = args(Path::new("/p"));
        assert_eq!(
            args,
            [
                "--headless",
                "--remote-debugging-pipe",
                "--use-mock-keychain",
                "--no-first-run",
                "--no-default-browser-check",
                "--force-device-scale-factor=2",
                "--user-data-dir=/p",
                "about:blank",
            ]
        );
    }
}
