use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::GitError;

/// A task: the work tree of a folder, its repository (shared by every worktree) and the branch
/// checked out there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub root: PathBuf,
    pub common_dir: PathBuf,
    pub branch: String,
}

/// A `git -C <dir>` command that writes: never prompts, never takes optional locks (an agent may
/// be running git in the same folder), reads nothing from stdin. The owner's config applies in
/// full (credentials, pre-push hooks).
pub(crate) fn git_write(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    cmd
}

/// A read-only `git -C <dir>` command: as `git_write`, and a repository's fsmonitor hook or an
/// `ext::` transport cannot run a program while sh1ft reads it.
pub(crate) fn git(dir: &Path) -> Command {
    let mut cmd = git_write(dir);
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "protocol.ext.allow=never",
    ]);
    cmd
}

/// Runs the command; only a failure to start `git` at all is an error.
pub(crate) fn output(cmd: &mut Command) -> Result<Output, GitError> {
    cmd.output()
        .map_err(|e| GitError::Failed(format!("cannot run git: {e}")))
}

/// Runs the command and returns at most `max` bytes of its stdout, and whether it had more (the
/// process is then killed rather than read to the end). A non-zero exit of a complete run is
/// `Failed` with git's message.
pub(crate) fn run_bounded(cmd: &mut Command, max: usize) -> Result<(Vec<u8>, bool), GitError> {
    let spawn_error = |e: std::io::Error| GitError::Failed(format!("cannot run git: {e}"));
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(spawn_error)?;
    // Drained on its own thread so a chatty stderr cannot block git while stdout is read.
    let stderr = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = err.by_ref().take(64 * 1024).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            bytes
        })
    });
    let mut stdout = Vec::new();
    let read = match child.stdout.take() {
        Some(out) => out
            .take(u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut stdout),
        None => Ok(0),
    };
    let truncated = stdout.len() > max;
    if truncated {
        stdout.truncate(max);
        let _ = child.kill();
    }
    let status = child.wait().map_err(spawn_error)?;
    let stderr = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
    read.map_err(|e| GitError::Failed(format!("reading git output: {e}")))?;
    if truncated || status.success() {
        return Ok((stdout, truncated));
    }
    Err(failure(&Output {
        status,
        stdout: Vec::new(),
        stderr,
    }))
}

/// Runs the command and returns its stdout; a non-zero exit is `Failed` with git's message.
pub(crate) fn run(cmd: &mut Command) -> Result<Vec<u8>, GitError> {
    let out = output(cmd)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(failure(&out))
    }
}

pub(crate) fn failure(out: &Output) -> GitError {
    let message = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if message.is_empty() {
        GitError::Failed(format!("git exited with {}", out.status))
    } else {
        GitError::Failed(message)
    }
}

/// Stdout as text without its trailing newline.
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\n')
        .to_owned()
}

/// The task of the folder `cwd`: refused outside a work tree and on a detached HEAD.
pub fn resolve(cwd: &Path) -> Result<Task, GitError> {
    let out = output(git(cwd).args([
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ]))?;
    if !out.status.success() {
        return Err(GitError::NotInRepo);
    }
    let mut lines = out.stdout.split(|b| *b == b'\n');
    let (Some(root), Some(common_dir)) = (lines.next(), lines.next()) else {
        return Err(GitError::NotInRepo);
    };
    if root.is_empty() || common_dir.is_empty() {
        return Err(GitError::NotInRepo);
    }
    let root = PathBuf::from(OsStr::from_bytes(root));
    let common_dir = PathBuf::from(OsStr::from_bytes(common_dir));

    // The full ref, not `--short`: a tag of the same name would shorten it to `heads/<name>`.
    let head = output(git(&root).args(["symbolic-ref", "-q", "HEAD"]))?;
    if !head.status.success() {
        return Err(GitError::DetachedHead);
    }
    let head = text(&head.stdout);
    let branch = head
        .strip_prefix("refs/heads/")
        .filter(|b| !b.is_empty())
        .ok_or(GitError::DetachedHead)?
        .to_owned();
    Ok(Task {
        root,
        common_dir,
        branch,
    })
}

/// The canonical `git-common-dir` of the work tree holding `path`: the repository every
/// worktree of it shares. Unlike [`resolve`], a detached HEAD is fine. `NotInRepo` only for a
/// folder git says is in no repository; anything else git refuses (a missing folder, a file,
/// no work tree, a repository it does not trust) is `Failed`, never taken for "no repository".
pub fn common_dir(path: &Path) -> Result<PathBuf, GitError> {
    if !path.is_dir() {
        return Err(GitError::Failed(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    // The C locale, so git's refusal reads the same in any language.
    let out = output(git(path).env("LC_ALL", "C").args([
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
        "--git-common-dir",
    ]))?;
    if !out.status.success() {
        let message = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if out.status.code() == Some(128) && message.contains("not a git repository") {
            return Err(GitError::NotInRepo);
        }
        return Err(GitError::Failed(message));
    }
    let mut lines = out.stdout.split(|b| *b == b'\n');
    let (Some(root), Some(common_dir)) = (lines.next(), lines.next()) else {
        return Err(GitError::NotInRepo);
    };
    if root.is_empty() || common_dir.is_empty() {
        return Err(GitError::NotInRepo);
    }
    PathBuf::from(OsStr::from_bytes(common_dir))
        .canonicalize()
        .map_err(|e| GitError::Failed(format!("cannot read the repository folder: {e}")))
}

/// Whether both tasks belong to the same repository (any worktree of it).
pub fn same_repository(a: &Task, b: &Task) -> bool {
    match (a.common_dir.canonicalize(), b.common_dir.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The default branch: `origin/HEAD`, else a local `main`, else `master`.
pub fn default_branch(task: &Task) -> Result<String, GitError> {
    default_ref(task)?
        .map(|(name, _)| name)
        .ok_or(GitError::NoDefaultBranch)
}

/// The default branch's name and the ref to diff against (`refs/remotes/origin/<name>` when
/// `origin/HEAD` names one that exists, else the local branch), or `None` when there is none.
pub(crate) fn default_ref(task: &Task) -> Result<Option<(String, String)>, GitError> {
    let origin_head =
        output(git(&task.root).args(["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]))?;
    if origin_head.status.success() {
        let full = text(&origin_head.stdout);
        if let Some(name) = full.strip_prefix("refs/remotes/origin/")
            && !name.is_empty()
            && commit_exists(task, &full)?
        {
            return Ok(Some((name.to_owned(), full.clone())));
        }
    }
    for name in ["main", "master"] {
        let full = format!("refs/heads/{name}");
        if commit_exists(task, &full)? {
            return Ok(Some((name.to_owned(), full)));
        }
    }
    Ok(None)
}

/// Whether `rev` names a commit (false for an unborn branch).
pub(crate) fn commit_exists(task: &Task, rev: &str) -> Result<bool, GitError> {
    let out = output(git(&task.root).args([
        "rev-parse",
        "-q",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ]))?;
    Ok(out.status.success())
}

/// Whether the work tree has any change, untracked files included.
pub fn is_dirty(task: &Task) -> Result<bool, GitError> {
    let out =
        run(git(&task.root).args(["status", "--porcelain", "-z", "--untracked-files=normal"]))?;
    Ok(!out.is_empty())
}

/// The URL of `origin`, as `git push` would use it.
pub fn origin_url(task: &Task) -> Result<String, GitError> {
    let remotes = run(git(&task.root).arg("remote"))?;
    if !remotes.split(|b| *b == b'\n').any(|r| r == b"origin") {
        return Err(GitError::NoOrigin);
    }
    let url = run(git(&task.root).args(["remote", "get-url", "origin"]))?;
    Ok(text(&url))
}

/// Every URL `git push origin` pushes to (`pushurl`, each of several, `pushInsteadOf` applied;
/// the fetch URL when none is set).
pub fn origin_push_urls(task: &Task) -> Result<Vec<String>, GitError> {
    origin_url(task)?;
    let urls = run(git(&task.root).args(["remote", "get-url", "--push", "--all", "origin"]))?;
    Ok(text(&urls)
        .lines()
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Subjects of the commits on HEAD since `base`, oldest first.
pub fn commit_subjects(task: &Task, base: &str) -> Result<Vec<String>, GitError> {
    let out = run(git(&task.root).args([
        "log",
        "--no-color",
        "--reverse",
        "--format=%s",
        "-z",
        "--end-of-options",
        &format!("{base}..HEAD"),
        "--",
    ]))?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

/// Subjects of the branch's own commits, oldest first: those on HEAD and not on the default
/// branch (its `origin` copy when `origin/HEAD` names one). Empty without a default branch.
pub fn branch_subjects(task: &Task) -> Result<Vec<String>, GitError> {
    match default_ref(task)? {
        Some((_, rev)) => commit_subjects(task, &rev),
        None => Ok(Vec::new()),
    }
}

/// Whether `origin`'s copy of the branch, as the last push or fetch left it, is HEAD.
pub fn is_pushed(task: &Task) -> Result<bool, GitError> {
    let head = commit_of(task, "HEAD")?;
    let upstream = commit_of(task, &format!("refs/remotes/origin/{}", task.branch))?;
    Ok(head.is_some() && head == upstream)
}

/// The commit `rev` names, or `None` when it names none.
fn commit_of(task: &Task, rev: &str) -> Result<Option<String>, GitError> {
    let out = output(git(&task.root).args([
        "rev-parse",
        "-q",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ]))?;
    Ok(out.status.success().then(|| text(&out.stdout)))
}

/// The most bytes of `for-each-ref` output read: a repository with tens of thousands of branches
/// is cut there rather than read whole.
const BRANCHES_MAX_BYTES: usize = 1024 * 1024;

/// The repository's local branches (`refs/heads`), by name, in git's order (sorted). Each name is
/// as git stores it: never read by a shell.
pub fn local_branches(task: &Task) -> Result<Vec<String>, GitError> {
    let (out, _) = run_bounded(
        git(&task.root).args([
            "for-each-ref",
            // Not `:short`: a tag of the same name would shorten it to `heads/<name>`.
            "--format=%(refname:lstrip=2)",
            "refs/heads",
        ]),
        BRANCHES_MAX_BYTES,
    )?;
    Ok(out
        .split(|b| *b == b'\n')
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// Switches the task's work tree to the local branch `name` (`git switch --no-guess`): never
/// creates one from a remote, never forces, stashes or discards. Local changes that would be
/// lost make git refuse, with its message. A name that is empty or starts with `-` is refused
/// before git runs.
pub fn switch_branch(task: &Task, name: &str) -> Result<(), GitError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(GitError::Failed(format!("not a branch name: {name:?}")));
    }
    // Writes: the owner's post-checkout hooks run, as with their own `git switch`.
    run(git_write(&task.root).args(["switch", "--no-guess", "--", name]))?;
    Ok(())
}
