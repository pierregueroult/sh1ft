use crate::repo::{git_write, origin_url, run};
use crate::{GitError, Task};

/// Pushes the task's branch to `origin` and sets it as the upstream. Refuses the default branch;
/// never forces.
pub fn push(task: &Task, default_branch: &str) -> Result<(), GitError> {
    if task.branch == default_branch {
        return Err(GitError::DefaultBranch);
    }
    origin_url(task)?;
    // A full `src:dst` refspec: a branch named `+name` would otherwise read as a forced push,
    // and `--` keeps any argument after it from being taken as an option.
    let refspec = format!("refs/heads/{0}:refs/heads/{0}", task.branch);
    run(git_write(&task.root).args(["push", "-u", "origin", "--", &refspec]))?;
    Ok(())
}
