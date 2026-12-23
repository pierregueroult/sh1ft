//! The lifecycle of the task browsers: where each task's profile and files live, which browsers
//! to stop when idle or to make room under the cap, and how a browser ends.

use crate::{Browser, BrowserError};
use std::collections::HashSet;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The length of a task key: 16 lowercase hex characters, as the window gives each task.
const KEY_LEN: usize = 16;

/// `<run>/browser/<task>/profile`, for a valid task key only (see `is_task_key`).
pub fn profile_dir(run: &Path, task: &str) -> Result<PathBuf, BrowserError> {
    Ok(task_dir(run, task)?.join("profile"))
}

/// `<run>/browser/<task>/files`, for a valid task key only (see `is_task_key`).
pub fn files_dir(run: &Path, task: &str) -> Result<PathBuf, BrowserError> {
    Ok(task_dir(run, task)?.join("files"))
}

/// `<run>/browser/<task>/counters.json`, for a valid task key only (see `is_task_key`): the
/// task's frame and reference counters, kept past its browsers.
pub fn counters_path(run: &Path, task: &str) -> Result<PathBuf, BrowserError> {
    Ok(task_dir(run, task)?.join("counters.json"))
}

fn task_dir(run: &Path, task: &str) -> Result<PathBuf, BrowserError> {
    if !is_task_key(task) {
        return Err(BrowserError::Refused(format!("not a task key: {task:?}")));
    }
    Ok(run.join("browser").join(task))
}

/// Exactly 16 lowercase hex characters: one plain path component, never `..`, `/` or empty.
pub fn is_task_key(task: &str) -> bool {
    task.len() == KEY_LEN && task.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Writes `bytes` to the file `path`, created with mode 0600 (as the task's files) or replaced
/// keeping its mode, never through a symlink: a `path` that is one fails as `InvalidInput`, its
/// target left as it was.
pub fn write_no_follow(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    open_no_follow(path, Some(0o600))?.write_all(bytes)
}

/// `write_no_follow`, the file left with mode 0600 whether new or not.
pub(crate) fn write_private_no_follow(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = open_no_follow(path, Some(0o600))?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)
}

fn open_no_follow(path: &Path, mode: Option<u32>) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW);
    if let Some(mode) = mode {
        options.mode(mode);
    }
    options
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(libc::ELOOP) => std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "is a symlink, never written through",
            ),
            _ => error,
        })
}

/// Creates `dir` and its missing parents with mode 0700, then refuses it unless it is a real
/// folder owned by this user (a symlink is refused, never followed); an existing folder open to
/// others is narrowed to 0700.
pub fn prepare(dir: &Path) -> Result<(), BrowserError> {
    let fail = |reason: String| BrowserError::Launch(format!("{}: {reason}", dir.display()));
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .or_else(|e| match std::fs::symlink_metadata(dir) {
            // An existing symlink or file: refused below, with a clearer reason.
            Ok(_) => Ok(()),
            Err(_) => Err(e),
        })
        .map_err(|e| fail(e.to_string()))?;
    let meta = std::fs::symlink_metadata(dir).map_err(|e| fail(e.to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(fail("is a symlink".into()));
    }
    if !meta.is_dir() {
        return Err(fail("is not a folder".into()));
    }
    // SAFETY: `getuid` has no preconditions.
    if meta.uid() != unsafe { libc::getuid() } {
        return Err(fail("belongs to another user".into()));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| fail(e.to_string()))?;
    }
    Ok(())
}

/// Deletes every direct child of `<run>/browser/` named by a task key that is not live, and
/// returns what it deleted. A name that is not a task key is left alone; a symlink is unlinked,
/// never followed; a `<run>/browser` that is not a real folder is left alone.
pub fn sweep(run: &Path, live_tasks: &HashSet<String>) -> Vec<PathBuf> {
    let browser = run.join("browser");
    let real_folder = std::fs::symlink_metadata(&browser).is_ok_and(|meta| meta.is_dir());
    if !real_folder {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(&browser) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|key| is_task_key(key) && !live_tasks.contains(key))
        })
        .map(|entry| entry.path())
        .filter(|path| remove(path))
        .collect()
}

/// Deletes the whole folder of `task`, which closed: its profile, files, counters and any temp
/// file a crash left. A symlink is unlinked, never followed. True once it is gone or was never
/// there; false for a name that is not a task key.
pub fn remove_task(run: &Path, task: &str) -> bool {
    let Ok(dir) = task_dir(run, task) else {
        return false;
    };
    std::fs::symlink_metadata(&dir).is_err() || remove(&dir)
}

/// Removes `path` without following it if it is a symlink. True once it is gone.
fn remove(path: &Path) -> bool {
    let removed = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    removed.is_ok()
}

/// When a task's browser was last used (an agent command or the owner's input), and whether its
/// pane is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub task: String,
    pub last_used: Instant,
    pub on_screen: bool,
}

/// The tasks whose browser is off screen and unused for `idle` or more.
pub fn idle_to_stop(uses: &[Use], now: Instant, idle: Duration) -> Vec<String> {
    uses.iter()
        .filter(|u| !u.on_screen && now.saturating_duration_since(u.last_used) >= idle)
        .map(|u| u.task.clone())
        .collect()
}

/// With `uses` the live browsers, the one to stop before another starts, if the cap is reached:
/// the one unused the longest among those off screen, else the one unused the longest.
pub fn evict_for(uses: &[Use], cap: usize) -> Option<String> {
    if uses.len() < cap {
        return None;
    }
    let longest_idle = |candidates: &mut dyn Iterator<Item = &Use>| {
        candidates
            .min_by_key(|u| u.last_used)
            .map(|u| u.task.clone())
    };
    longest_idle(&mut uses.iter().filter(|u| !u.on_screen))
        .or_else(|| longest_idle(&mut uses.iter()))
}

/// Why a browser ends: `Normal` (the task closes, sh1ft quits) deletes its profile; `Crash` (the
/// process died, or the idle stop) keeps it for the restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Normal,
    Crash,
}

/// Closes `browser` (`Browser::close`, which also waits for its helpers), then for `Normal`
/// deletes `profile` and an emptied task folder ([`remove_ended`]), only once nothing of that
/// Chromium runs anymore. `end` itself signals
/// nothing: a browser closed earlier is not looked at again.
pub async fn end(browser: &Browser, ending: Ending, profile: &Path) {
    browser.close().await;
    if ending == Ending::Normal && browser.nothing_left() {
        remove_ended(profile);
    }
}

/// After a normal end: deletes `profile`, then its task folder `<task>` when its `files/` is
/// missing or empty. Files an agent saved there outlive the browser, so a folder holding some
/// stays, for the launch sweep once its task is gone. Only empty folders are removed past the
/// profile, never through a symlink.
fn remove_ended(profile: &Path) {
    if !remove(profile) {
        return;
    }
    let Some(task) = profile.parent() else {
        return;
    };
    let _ = std::fs::remove_dir(task.join("files"));
    let _ = std::fs::remove_dir(task);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder of this test under target/, emptied first.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("fleet-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
        dir
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    fn uses(now: Instant, list: &[(&str, u64, bool)]) -> Vec<Use> {
        list.iter()
            .map(|&(task, idle_minutes, on_screen)| Use {
                task: task.to_owned(),
                last_used: now - Duration::from_secs(idle_minutes * 60),
                on_screen,
            })
            .collect()
    }

    const LIVE: &str = "0123456789abcdef";
    const GONE: &str = "fedcba9876543210";
    const ALSO_GONE: &str = "00000000deadbeef";

    #[test]
    fn the_folders_sit_under_the_task_key() {
        let run = Path::new("/run/sh1ft");
        assert_eq!(
            profile_dir(run, LIVE).expect("key"),
            Path::new("/run/sh1ft/browser/0123456789abcdef/profile")
        );
        assert_eq!(
            files_dir(run, LIVE).expect("key"),
            Path::new("/run/sh1ft/browser/0123456789abcdef/files")
        );
    }

    #[test]
    fn only_a_task_key_names_a_folder() {
        let run = Path::new("/run/sh1ft");
        for bad in [
            "",
            "..",
            "../../../../etc",
            "/etc/passwd0000",
            "0123456789abcde/",
            "0123456789ABCDEF",
            "0123456789abcdeg",
            "0123456789abcde",
            "0123456789abcdef0",
            "Hôtel Brumelonde",
        ] {
            assert!(!is_task_key(bad), "{bad:?}");
            assert!(
                matches!(profile_dir(run, bad), Err(BrowserError::Refused(_))),
                "{bad:?}"
            );
            assert!(
                matches!(files_dir(run, bad), Err(BrowserError::Refused(_))),
                "{bad:?}"
            );
        }
        assert!(is_task_key(LIVE));
    }

    #[test]
    fn idle_needs_both_time_and_off_screen() {
        let now = Instant::now() + Duration::from_secs(3600);
        let idle = Duration::from_secs(15 * 60);
        let list = uses(
            now,
            &[
                ("on-screen", 20, true),
                ("off-screen", 16, false),
                ("recent", 14, false),
            ],
        );
        assert_eq!(idle_to_stop(&list, now, idle), ["off-screen"]);
        let exactly = uses(now, &[("fifteen", 15, false)]);
        assert_eq!(idle_to_stop(&exactly, now, idle), ["fifteen"]);
    }

    #[test]
    fn the_fifth_evicts_the_longest_idle_off_screen() {
        let now = Instant::now() + Duration::from_secs(3600);
        let four = uses(
            now,
            &[
                ("a", 30, true),
                ("b", 5, false),
                ("c", 9, false),
                ("d", 1, true),
            ],
        );
        assert_eq!(evict_for(&four, 4).as_deref(), Some("c"));
        assert_eq!(evict_for(&four[..3], 4), None, "room for a fourth");

        let all_on_screen = uses(
            now,
            &[
                ("a", 3, true),
                ("b", 7, true),
                ("c", 2, true),
                ("d", 1, true),
            ],
        );
        assert_eq!(evict_for(&all_on_screen, 4).as_deref(), Some("b"));
        assert_eq!(evict_for(&[], 0), None, "nothing to evict");
    }

    #[test]
    fn sweep_keeps_live_tasks_only() {
        let run = scratch("sweep");
        for key in [LIVE, GONE, ALSO_GONE] {
            std::fs::create_dir_all(profile_dir(&run, key).expect("key")).expect("profile");
        }
        let stray_key = run.join("browser/aaaaaaaaaaaaaaaa");
        std::fs::write(&stray_key, "Hôtel Brumelonde").expect("file named by a key");
        let not_a_key = run.join("browser/Hôtel Brumelonde");
        std::fs::create_dir_all(&not_a_key).expect("not a key");
        let live = HashSet::from([LIVE.to_owned()]);

        let mut deleted = sweep(&run, &live);
        deleted.sort();

        let browser = run.join("browser");
        assert_eq!(
            deleted,
            [
                browser.join(ALSO_GONE),
                stray_key.clone(),
                browser.join(GONE),
            ]
        );
        assert!(profile_dir(&run, LIVE).expect("key").is_dir());
        assert!(!browser.join(GONE).exists());
        assert!(not_a_key.is_dir(), "a name that is not a key is left alone");
        assert!(sweep(&run, &live).is_empty(), "nothing left to delete");
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn sweep_unlinks_a_symlink_and_keeps_its_target() {
        let run = scratch("sweep-link");
        let outside = run.join("outside");
        std::fs::create_dir_all(&outside).expect("outside");
        std::fs::write(outside.join("keep"), "Brumelonde").expect("keep");
        std::fs::create_dir_all(run.join("browser")).expect("browser");
        let link = run.join("browser").join(GONE);
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");

        assert_eq!(sweep(&run, &HashSet::new()), std::slice::from_ref(&link));

        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "the link is gone"
        );
        assert!(outside.join("keep").is_file(), "its target is untouched");
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn sweep_does_not_follow_a_symlinked_browser_folder() {
        let run = scratch("sweep-root");
        let outside = run.join("outside");
        std::fs::create_dir_all(outside.join(GONE)).expect("outside");
        let run_inner = run.join("run");
        std::fs::create_dir_all(&run_inner).expect("run");
        std::os::unix::fs::symlink(&outside, run_inner.join("browser")).expect("symlink");

        assert!(sweep(&run_inner, &HashSet::new()).is_empty());

        assert!(outside.join(GONE).is_dir());
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn a_normal_end_removes_the_task_folder_unless_it_holds_files() {
        let run = scratch("end-folder");
        for (task, files) in [(LIVE, None), (GONE, Some(false)), (ALSO_GONE, Some(true))] {
            prepare(&profile_dir(&run, task).expect("key")).expect("profile");
            std::fs::write(profile_dir(&run, task).expect("key").join("Cookies"), "x")
                .expect("cookie");
            let dir = files_dir(&run, task).expect("key");
            match files {
                Some(true) => {
                    prepare(&dir).expect("files");
                    std::fs::write(dir.join("Hôtel Brumelonde.png"), "png").expect("png");
                }
                Some(false) => prepare(&dir).expect("files"),
                None => {}
            }
            remove_ended(&profile_dir(&run, task).expect("key"));
        }
        let task_dir = |task: &str| run.join("browser").join(task);
        assert!(!task_dir(LIVE).exists(), "no files folder: all gone");
        assert!(!task_dir(GONE).exists(), "an empty files folder: all gone");
        assert!(
            files_dir(&run, ALSO_GONE)
                .expect("key")
                .join("Hôtel Brumelonde.png")
                .is_file(),
            "saved files outlive the browser"
        );
        assert!(!profile_dir(&run, ALSO_GONE).expect("key").exists());
        let _ = std::fs::remove_dir_all(&run);
    }

    /// A closed task's folder goes whole, files and a crash's temp file included; a symlinked
    /// one is unlinked, its target kept.
    #[test]
    fn a_closed_task_folder_goes_whole() {
        let run = scratch("remove-task");
        let task = "0123456789abcdef";
        let dir = run.join("browser").join(task);
        std::fs::create_dir_all(dir.join("files")).expect("files");
        std::fs::create_dir_all(dir.join("profile/Default")).expect("profile");
        std::fs::write(dir.join("files/screenshot-1.png"), "png").expect("shot");
        std::fs::write(dir.join("counters.json"), "{}").expect("counters");
        std::fs::write(dir.join(".counters-1-0.tmp"), "{}").expect("temp");
        assert!(remove_task(&run, task));
        assert!(!dir.exists());
        assert!(remove_task(&run, task), "already gone");
        assert!(!remove_task(&run, "../escape"));

        let target = run.join("elsewhere");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::write(target.join("kept"), "Brumelonde").expect("kept");
        std::os::unix::fs::symlink(&target, &dir).expect("symlink");
        assert!(remove_task(&run, task));
        assert!(std::fs::symlink_metadata(&dir).is_err(), "the link went");
        assert!(target.join("kept").exists(), "its target stays");
        let _ = std::fs::remove_dir_all(run);
    }

    #[test]
    fn prepare_refuses_a_symlink() {
        let run = scratch("prepare-link");
        let target = run.join("elsewhere");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).expect("0755");
        let link = run.join("profile");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        assert!(matches!(prepare(&link), Err(BrowserError::Launch(_))));
        assert_eq!(mode(&target), 0o755, "the target is left as it was");
        let _ = std::fs::remove_dir_all(&run);
    }

    #[test]
    fn prepare_refuses_a_file() {
        let run = scratch("prepare-file");
        let file = run.join("profile");
        std::fs::write(&file, "Brumelonde").expect("file");
        assert!(matches!(prepare(&file), Err(BrowserError::Launch(_))));
        let _ = std::fs::remove_dir_all(&run);
    }

    /// `/` is root's: a folder owned by someone else, whatever user runs the tests.
    #[test]
    fn prepare_refuses_a_folder_of_another_user() {
        // SAFETY: `getuid` has no preconditions.
        if unsafe { libc::getuid() } == 0 {
            return;
        }
        match prepare(Path::new("/")) {
            Err(BrowserError::Launch(reason)) => {
                assert!(reason.contains("belongs to another user"), "{reason}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn prepare_makes_every_new_folder_private() {
        let run = scratch("prepare-new");
        let profile = profile_dir(&run, LIVE).expect("key");
        prepare(&profile).expect("prepare");
        assert_eq!(mode(&profile), 0o700);
        assert_eq!(mode(&run.join("browser")), 0o700);
        assert_eq!(mode(&run.join("browser").join(LIVE)), 0o700);

        std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o755)).expect("0755");
        prepare(&profile).expect("prepare again");
        assert_eq!(mode(&profile), 0o700, "an existing folder is narrowed");
        let _ = std::fs::remove_dir_all(&run);
    }
}
