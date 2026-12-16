use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::parse::{Entry, added_hunks, count_lines, parse_meta, parse_patch};
use crate::repo::{commit_exists, default_ref, git, output, run, run_bounded};
use crate::{GitError, Task};

/// Past these, the diff lists the files and leaves their hunks to `file_hunks`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_lines: u32,
    pub max_files: usize,
    pub max_untracked_bytes: u64,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        max_lines: 5000,
        max_files: 300,
        max_untracked_bytes: 1_048_576,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    pub too_large: bool,
    pub added: u32,
    pub removed: u32,
    /// `None` for a binary or too large file, and for every file of an on-demand diff.
    pub hunks: Option<Vec<Hunk>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    /// The merge-base the branch is compared with; `None` when only uncommitted changes show (on
    /// the default branch, without one, or when the histories are unrelated).
    pub base: Option<String>,
    /// The default branch `base` was taken from (`main`); `None` with no `base`.
    #[serde(default)]
    pub base_branch: Option<String>,
    pub files: Vec<FileDiff>,
    /// Over the limits: hunks are left out, `file_hunks` loads one file's.
    pub on_demand: bool,
}

/// Options for every `git diff`: the owner's external diff tool, textconv filters, colors,
/// submodule log format and relative paths would otherwise change the output parsed here.
const DIFF_OPTIONS: [&str; 7] = [
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
    "--submodule=short",
    "-M",
];

/// Patch output with the usual `a/` and `b/` prefixes whatever `diff.noprefix` says.
const PATCH_OPTIONS: [&str; 3] = ["-p", "--src-prefix=a/", "--dst-prefix=b/"];

/// What the work tree is compared with.
struct Target {
    base: Option<String>,
    /// The default branch's name, once `base` is its merge-base.
    base_branch: Option<String>,
    rev: String,
}

fn target(task: &Task) -> Result<Target, GitError> {
    if !commit_exists(task, "HEAD")? {
        return Ok(Target {
            base: None,
            base_branch: None,
            rev: empty_tree(task)?,
        });
    }
    let (base, base_branch) = match default_ref(task)? {
        Some((name, full)) if name != task.branch => match merge_base(task, &full)? {
            Some(sha) => (Some(sha), Some(name)),
            None => (None, None),
        },
        _ => (None, None),
    };
    let rev = base.clone().unwrap_or_else(|| "HEAD".to_owned());
    Ok(Target {
        base,
        base_branch,
        rev,
    })
}

/// The revision `file_hunks` compares with when the caller has no base.
fn rev_for(task: &Task, base: Option<&str>) -> Result<String, GitError> {
    match base {
        Some(base) => Ok(base.to_owned()),
        None if commit_exists(task, "HEAD")? => Ok("HEAD".to_owned()),
        None => empty_tree(task),
    }
}

/// `None` when there is no common ancestor (unrelated histories).
fn merge_base(task: &Task, default_ref: &str) -> Result<Option<String>, GitError> {
    let out =
        output(git(&task.root).args(["merge-base", "--end-of-options", "HEAD", default_ref]))?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !sha.is_empty()).then_some(sha))
}

/// The empty tree of the repository's hash: what a repository without a commit is compared with.
fn empty_tree(task: &Task) -> Result<String, GitError> {
    let out = run(git(&task.root).args(["hash-object", "-t", "tree", "/dev/null"]))?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

fn diff_command(task: &Task) -> Command {
    let mut cmd = git(&task.root);
    cmd.args(DIFF_OPTIONS);
    cmd
}

/// A pathspec matching exactly `path`, without glob or magic interpretation.
fn literal(path: &[u8]) -> std::ffi::OsString {
    let mut spec = std::ffi::OsString::from(":(literal)");
    spec.push(OsStr::from_bytes(path));
    spec
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The task's diff: its branch against the merge-base with the default branch, plus uncommitted
/// changes, plus untracked files shown as added.
pub fn diff(task: &Task, limits: &Limits) -> Result<Diff, GitError> {
    let target = target(task)?;
    let meta = run(diff_command(task).args([
        "--raw",
        "--numstat",
        "-z",
        "--end-of-options",
        &target.rev,
        "--",
    ]))?;
    let entries = parse_meta(&meta)?;
    let untracked = list_untracked(task, None)?;

    let total_files = entries.len() + untracked.len();
    let mut files: Vec<FileDiff> = entries.iter().map(tracked_file).collect();
    let mut lines: u64 = files
        .iter()
        .map(|f| u64::from(f.added) + u64::from(f.removed))
        .sum();
    let max_lines = u64::from(limits.max_lines);
    let mut loaded: Vec<Content> = Vec::with_capacity(untracked.len());
    for rel in &untracked {
        // Once over a limit the diff is on demand anyway: the remaining files are not read.
        let read = total_files <= limits.max_files && lines <= max_lines;
        let content = load_untracked(&task.root, rel, limits, read);
        let file = untracked_file(rel, &content);
        lines += u64::from(file.added);
        files.push(file);
        loaded.push(content);
    }
    let on_demand = total_files > limits.max_files || lines > max_lines;

    if !on_demand {
        fill_tracked_hunks(task, &target.rev, &entries, &mut files[..entries.len()])?;
        for (file, content) in files[entries.len()..].iter_mut().zip(&loaded) {
            if let Content::Text(text) | Content::Link(text) = content {
                file.hunks = Some(added_hunks(text));
            }
        }
    }
    Ok(Diff {
        base: target.base,
        base_branch: target.base_branch,
        files,
        on_demand,
    })
}

fn tracked_file(entry: &Entry) -> FileDiff {
    let (added, removed) = entry.counts.unwrap_or((0, 0));
    FileDiff {
        path: lossy(&entry.path),
        old_path: entry.old_path.as_deref().map(lossy),
        status: entry.status,
        binary: entry.counts.is_none(),
        too_large: false,
        added,
        removed,
        hunks: None,
    }
}

/// Loads every tracked file's hunks in one patch. Its blocks come in the order of the raw
/// records; if their number differs, or the patch is over [`UNIFIED_BUDGET`], each file is loaded
/// on its own, all of them within one [`UNIFIED_BUDGET`] together: a file whose patch is over
/// what is left of it is marked `too_large`.
fn fill_tracked_hunks(
    task: &Task,
    rev: &str,
    entries: &[Entry],
    files: &mut [FileDiff],
) -> Result<(), GitError> {
    if entries.is_empty() {
        return Ok(());
    }
    let (patch, truncated) = run_bounded(
        diff_command(task)
            .args(PATCH_OPTIONS)
            .args(["--end-of-options", rev, "--"]),
        UNIFIED_BUDGET,
    )?;
    let blocks = if truncated {
        Vec::new()
    } else {
        parse_patch(&patch)
    };
    if !truncated && blocks.len() == entries.len() {
        for (file, hunks) in files.iter_mut().zip(blocks) {
            if !file.binary {
                file.hunks = Some(hunks);
            }
        }
        return Ok(());
    }
    let mut left = UNIFIED_BUDGET;
    for (file, entry) in files.iter_mut().zip(entries) {
        if file.binary {
            continue;
        }
        let read = match left {
            0 => None,
            _ => tracked_hunks(task, rev, &entry.path, entry.old_path.as_deref(), left)?,
        };
        match read {
            Some((hunks, bytes)) => {
                left = left.saturating_sub(bytes);
                file.hunks = Some(hunks);
            }
            None => file.too_large = true,
        }
    }
    Ok(())
}

/// The hunks of `path`; with its `old_path`, both names are in the pathspec so the rename is
/// paired as in the full diff instead of showing the whole file as added. With the patch's size
/// in bytes; `None` when it is over `budget` (git is stopped there).
fn tracked_hunks(
    task: &Task,
    rev: &str,
    path: &[u8],
    old_path: Option<&[u8]>,
    budget: usize,
) -> Result<Option<(Vec<Hunk>, usize)>, GitError> {
    let mut cmd = diff_command(task);
    cmd.args(PATCH_OPTIONS)
        .args(["--end-of-options", rev, "--"])
        .arg(literal(path));
    if let Some(old) = old_path {
        cmd.arg(literal(old));
    }
    let (patch, truncated) = run_bounded(&mut cmd, budget)?;
    if truncated {
        return Ok(None);
    }
    let hunks = parse_patch(&patch).into_iter().flatten().collect();
    Ok(Some((hunks, patch.len())))
}

/// One file's hunks, for a diff loaded on demand. `base` is the diff's `base`, `old_path` the
/// file's `old_path` (a rename). `None` when the file is too large to show: an untracked file
/// over `max_untracked_bytes`, a tracked one whose patch is over [`UNIFIED_BUDGET`].
pub fn file_hunks(
    task: &Task,
    base: Option<&str>,
    path: &str,
    old_path: Option<&str>,
) -> Result<Option<Vec<Hunk>>, GitError> {
    let untracked = list_untracked(task, Some(path.as_bytes()))?;
    if let Some(rel) = untracked.first() {
        return Ok(
            match load_untracked(&task.root, rel, &Limits::DEFAULT, true) {
                Content::Text(text) | Content::Link(text) => Some(added_hunks(&text)),
                Content::TooLarge(_) => None,
                _ => Some(Vec::new()),
            },
        );
    }
    let rev = rev_for(task, base)?;
    let hunks = tracked_hunks(
        task,
        &rev,
        path.as_bytes(),
        old_path.map(str::as_bytes),
        UNIFIED_BUDGET,
    )?;
    Ok(hunks.map(|(hunks, _)| hunks))
}

/// The byte budget of `unified`, and of one patch read for the diff view's hunks.
pub const UNIFIED_BUDGET: usize = 4 * 1024 * 1024;

/// The task's diff as unified text, untracked files included, for an agent to read. At most
/// `UNIFIED_BUDGET` bytes plus a closing notice.
pub fn unified(task: &Task) -> Result<String, GitError> {
    unified_within(task, UNIFIED_BUDGET)
}

/// `unified` with a byte budget: past it, the rest is replaced by a notice line.
pub fn unified_within(task: &Task, budget: usize) -> Result<String, GitError> {
    let target = target(task)?;
    let (patch, truncated) = run_bounded(
        diff_command(task)
            .args(PATCH_OPTIONS)
            .args(["--end-of-options", &target.rev, "--"]),
        budget,
    )?;
    let untracked = list_untracked(task, None)?;
    if truncated {
        // Cut at the last whole line; the budget may end inside a multi-byte character.
        let end = patch.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let mut text = String::from_utf8_lossy(&patch[..end]).into_owned();
        text.push_str(&format!(
            "Diff truncated at {budget} bytes: the rest and {} untracked files are not shown\n",
            untracked.len()
        ));
        return Ok(text);
    }
    let mut text = String::from_utf8_lossy(&patch).into_owned();
    for (i, rel) in untracked.iter().enumerate() {
        let content = load_untracked(&task.root, rel, &Limits::DEFAULT, true);
        let mut block = String::new();
        render_untracked(&mut block, &lossy(rel), &content);
        if text.len() + block.len() > budget {
            text.push_str(&format!(
                "Diff truncated at {budget} bytes: {} more untracked files are not shown\n",
                untracked.len() - i
            ));
            break;
        }
        text.push_str(&block);
    }
    Ok(text)
}

fn render_untracked(out: &mut String, path: &str, content: &Content) {
    out.push_str(&format!("diff --git a/{path} b/{path}\n"));
    let (mode, body) = match content {
        Content::Text(body) => ("100644", body),
        Content::Link(target) => ("120000", target),
        Content::Binary => {
            out.push_str(&format!("Binary files /dev/null and b/{path} differ\n"));
            return;
        }
        Content::TooLarge(size) => {
            out.push_str(&format!(
                "File b/{path} is too large to show ({size} bytes)\n"
            ));
            return;
        }
        Content::Unread => {
            out.push_str(&format!("File b/{path} is not shown\n"));
            return;
        }
    };
    out.push_str(&format!("new file mode {mode}\n"));
    let hunks = added_hunks(body);
    if hunks.is_empty() {
        return;
    }
    out.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
    for hunk in hunks {
        out.push_str(&hunk.header);
        out.push('\n');
        for line in hunk.lines {
            out.push('+');
            out.push_str(&line.text);
            out.push('\n');
        }
    }
    if !body.ends_with('\n') {
        out.push_str("\\ No newline at end of file\n");
    }
}

/// Untracked files (`--exclude-standard`), as raw paths relative to the root; only `path` when
/// given.
fn list_untracked(task: &Task, path: Option<&[u8]>) -> Result<Vec<Vec<u8>>, GitError> {
    let mut cmd = git(&task.root);
    cmd.args(["ls-files", "-z", "--others", "--exclude-standard", "--"]);
    if let Some(path) = path {
        cmd.arg(literal(path));
    }
    let out = run(&mut cmd)?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// An untracked file as shown in the diff.
enum Content {
    /// A text file.
    Text(String),
    /// A symlink's target path: the link itself is never followed.
    Link(String),
    /// Not UTF-8, holds a NUL byte, or is not a regular file (a nested repository, a FIFO).
    Binary,
    /// Over `max_untracked_bytes`, with its size.
    TooLarge(u64),
    /// Left unread (over the file limit) or gone before it could be read.
    Unread,
}

fn load_untracked(root: &Path, rel: &[u8], limits: &Limits, read: bool) -> Content {
    let full = root.join(OsStr::from_bytes(rel));
    let Ok(meta) = fs::symlink_metadata(&full) else {
        return Content::Unread;
    };
    if meta.len() > limits.max_untracked_bytes {
        return Content::TooLarge(meta.len());
    }
    if !read {
        return Content::Unread;
    }
    if meta.file_type().is_symlink() {
        return match fs::read_link(&full) {
            Ok(target) => Content::Link(lossy(target.as_os_str().as_bytes())),
            Err(_) => Content::Unread,
        };
    }
    if !meta.file_type().is_file() {
        return Content::Binary;
    }
    match read_regular(&full, &meta, limits.max_untracked_bytes) {
        Some(bytes) => text_or_binary(bytes),
        None => Content::Unread,
    }
}

/// Reads a regular file, refusing it if it was swapped (for a symlink, say) since `meta` was
/// taken or grew past `max` bytes.
fn read_regular(full: &Path, meta: &fs::Metadata, max: u64) -> Option<Vec<u8>> {
    let file = File::open(full).ok()?;
    let opened = file.metadata().ok()?;
    if opened.dev() != meta.dev() || opened.ino() != meta.ino() || !opened.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

fn text_or_binary(bytes: Vec<u8>) -> Content {
    if bytes.contains(&0) {
        return Content::Binary;
    }
    match String::from_utf8(bytes) {
        Ok(text) => Content::Text(text),
        Err(_) => Content::Binary,
    }
}

fn untracked_file(rel: &[u8], content: &Content) -> FileDiff {
    let added = match content {
        Content::Text(text) | Content::Link(text) => count_lines(text),
        _ => 0,
    };
    FileDiff {
        path: lossy(rel),
        old_path: None,
        status: FileStatus::Untracked,
        binary: matches!(content, Content::Binary),
        too_large: matches!(content, Content::TooLarge(_)),
        added,
        removed: 0,
        hunks: None,
    }
}
