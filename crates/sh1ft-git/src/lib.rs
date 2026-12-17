//! A task's view of git: the repository and branch of a folder, the diff of that branch against
//! its merge-base with the default branch (plus uncommitted and untracked files), and the push of
//! the branch to `origin`.
//!
//! Runs the system `git` (so the owner's config, hooks and credentials apply), one synchronous
//! process per call, never through a shell. Callers run it off the UI thread.

mod diff;
mod parse;
mod push;
mod repo;

pub use diff::{
    Diff, DiffLine, FileDiff, FileStatus, Hunk, Limits, LineKind, UNIFIED_BUDGET, diff, file_hunks,
    unified, unified_within,
};
pub use push::{PROTECTED_BRANCHES, push};
pub use repo::{
    Task, branch_subjects, commit_subjects, common_dir, default_branch, is_dirty, is_pushed,
    local_branches, origin_push_urls, origin_url, resolve, same_repository, switch_branch,
};

/// Why a git operation was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitError {
    #[error("not inside a git repository")]
    NotInRepo,
    #[error("HEAD is detached: check out a branch first")]
    DetachedHead,
    #[error("no default branch found (no origin/HEAD, main or master)")]
    NoDefaultBranch,
    #[error("refusing to push the default branch")]
    DefaultBranch,
    #[error("the repository has no origin remote")]
    NoOrigin,
    #[error("git failed: {0}")]
    Failed(String),
}
