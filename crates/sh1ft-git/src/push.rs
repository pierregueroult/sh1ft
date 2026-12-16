use crate::repo::{git_write, origin_url, run};
use crate::{GitError, Task};

/// Branches never pushed, whatever the repository names as its default: the agent controls
/// `origin/HEAD` and the local branches.
pub const PROTECTED_BRANCHES: [&str; 2] = ["main", "master"];

/// Pushes the task's branch to `origin` and sets it as the upstream. Refuses `default_branch`
/// and [`PROTECTED_BRANCHES`]; never forces.
pub fn push(task: &Task, default_branch: &str) -> Result<(), GitError> {
    if task.branch == default_branch || PROTECTED_BRANCHES.contains(&task.branch.as_str()) {
        return Err(GitError::DefaultBranch);
    }
    origin_url(task)?;
    // A full `src:dst` refspec: a branch named `+name` would otherwise read as a forced push,
    // and `--` keeps any argument after it from being taken as an option.
    let refspec = format!("refs/heads/{0}:refs/heads/{0}", task.branch);
    // `ext::` transports run any command a URL names: refused, as on the reads. Not
    // `core.fsmonitor=false`: `-c` reaches the git commands of the owner's pre-push hooks
    // (`GIT_CONFIG_PARAMETERS`), and those must run as in a shell.
    run(git_write(&task.root).args([
        "-c",
        "protocol.ext.allow=never",
        "push",
        "-u",
        "origin",
        "--",
        &refspec,
    ]))?;
    Ok(())
}
