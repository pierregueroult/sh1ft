//! `mr.open`: pushes the task's branch and opens its merge request on GitLab.

use std::sync::Arc;

use sh1ft_api::{ApiError, ErrorCode, MrOpenResult};
use sh1ft_forge::{ForgeError, GitLab, Remote, TokenStore, parse_remote};
use sh1ft_git::{GitError, PROTECTED_BRANCHES, Task};

/// Makes the GitLab client of a host from its token.
pub type Connect = Arc<dyn Fn(&str, &str) -> Result<GitLab, ForgeError> + Send + Sync>;

/// How the handler reaches GitLab: the tokens by host, and the client of a host. The app uses
/// the Keychain and `https://<host>`; tests a store in memory and a local stub.
#[derive(Clone)]
pub struct ForgeAccess {
    pub store: Arc<dyn TokenStore>,
    pub connect: Connect,
}

/// The tokens' store, for the settings and the UI's offers: the one the handler reads.
#[derive(Clone)]
pub struct ForgeTokens(pub Arc<dyn TokenStore>);

impl gpui::Global for ForgeTokens {}

impl ForgeAccess {
    /// The Keychain's tokens, and GitLab over HTTPS at the host `origin` names.
    pub fn system() -> ForgeAccess {
        ForgeAccess {
            store: Arc::new(sh1ft_forge::KeychainStore::new()),
            connect: Arc::new(GitLab::for_host),
        }
    }
}

/// What `mr.open` was asked, past the task: the command's `--title`, `--description`, `--draft`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MrRequest {
    pub title: Option<String>,
    pub description: Option<String>,
    pub draft: bool,
}

/// Why `mr.open` refused. `host` names the host without a token (`NoForgeToken`), for the UI's
/// offer to copy `glab`'s.
#[derive(Debug, Clone, PartialEq)]
pub struct MrRefused {
    pub error: ApiError,
    pub host: Option<String>,
}

impl From<ApiError> for MrRefused {
    fn from(error: ApiError) -> MrRefused {
        MrRefused { error, host: None }
    }
}

impl From<GitError> for MrRefused {
    fn from(error: GitError) -> MrRefused {
        git_error(error).into()
    }
}

/// Opens the merge request of `task`'s branch, its folder already checked, on a blocking thread.
/// In order, each refusal's code in brackets: the local default branch [`NoDefaultBranch`], not
/// on it nor on `main` or `master` [`DefaultBranch`], `origin` and its host, the push URL naming
/// the same project [`NoOrigin`], a token for that host [`NoForgeToken`], not on the project's
/// default branch as GitLab says [`DefaultBranch`], a clean tree [`UncommittedChanges`]; then an
/// open merge request from the branch is returned as is, pushed first unless `origin` has the
/// branch's HEAD; else the push [`Git`] and the creation [`Forge`], against GitLab's default
/// branch. Never commits, stages, forces or merges.
///
/// The local default branch comes from refs the agent controls (`origin/HEAD`, local branches):
/// it only refuses early. What is never pushed is GitLab's default branch and `main`/`master`.
///
/// [`NoDefaultBranch`]: ErrorCode::NoDefaultBranch
/// [`DefaultBranch`]: ErrorCode::DefaultBranch
/// [`NoOrigin`]: ErrorCode::NoOrigin
/// [`NoForgeToken`]: ErrorCode::NoForgeToken
/// [`UncommittedChanges`]: ErrorCode::UncommittedChanges
/// [`Git`]: ErrorCode::Git
/// [`Forge`]: ErrorCode::Forge
pub fn open(
    task: &Task,
    forge: &ForgeAccess,
    request: &MrRequest,
) -> Result<MrOpenResult, MrRefused> {
    // Only from the repository: never from anything the caller sends.
    let local_default = sh1ft_git::default_branch(task)?;
    if task.branch == local_default || PROTECTED_BRANCHES.contains(&task.branch.as_str()) {
        return Err(GitError::DefaultBranch.into());
    }
    let remote = origin_project(task)?;
    let project = format!("{}/{}", remote.host, remote.project);
    let Some(token) = forge.store.get(&remote.host) else {
        return Err(MrRefused {
            error: api_error(ErrorCode::NoForgeToken, no_token(&remote.host)),
            host: Some(remote.host),
        });
    };
    let gitlab = (forge.connect)(&remote.host, &token).map_err(|e| forge_error(&project, &e))?;
    drop(token);
    let target = gitlab
        .default_branch(&remote.project)
        .map_err(|e| forge_error(&project, &e))?;
    if task.branch == target {
        return Err(GitError::DefaultBranch.into());
    }
    if sh1ft_git::is_dirty(task)? {
        return Err(refused(
            ErrorCode::UncommittedChanges,
            "the work tree has uncommitted changes: commit them with git first (sh1ft never \
             commits for you)",
        ));
    }
    let opened = gitlab
        .open_mr(&remote.project, &task.branch)
        .map_err(|e| forge_error(&project, &e))?;
    if let Some(url) = opened {
        if !sh1ft_git::is_pushed(task)? {
            sh1ft_git::push(task, &target)?;
        }
        return Ok(result(&url, false, project));
    }
    let subjects = sh1ft_git::branch_subjects(task)?;
    sh1ft_git::push(task, &target)?;
    let url = gitlab
        .create_mr(
            &remote.project,
            &task.branch,
            &target,
            &title_of(request.title.as_deref(), &subjects, &task.branch),
            &description_of(request.description.as_deref(), &subjects),
            request.draft,
        )
        .map_err(|e| forge_error(&project, &e))?;
    Ok(result(&url, true, project))
}

/// The host and project `origin` names, its push URL naming the same: else the branch would go
/// to one project and the merge request be opened on another.
fn origin_project(task: &Task) -> Result<Remote, MrRefused> {
    let url = sh1ft_git::origin_url(task)?;
    let Some(remote) = parse_remote(&url) else {
        return Err(refused(
            ErrorCode::NoOrigin,
            "origin's URL names no host and project to open a merge request on",
        ));
    };
    let push_url = sh1ft_git::origin_push_url(task)?;
    match parse_remote(&push_url) {
        Some(pushed) if pushed == remote => Ok(remote),
        pushed => Err(refused(
            ErrorCode::NoOrigin,
            format!(
                "origin fetches from {}/{} but pushes to {}: set both to the same project",
                remote.host,
                remote.project,
                pushed.map_or_else(
                    || "a URL that names no GitLab project".to_owned(),
                    |p| format!("{}/{}", p.host, p.project)
                ),
            ),
        )),
    }
}

/// What the agent and the owner read without a token for `host`. It never offers `glab`'s:
/// that offer is the owner's, in the UI.
fn no_token(host: &str) -> String {
    format!(
        "no GitLab token for {host}: add one in sh1ft's Settings, GitLab section (a personal \
         access token with the api scope)"
    )
}

/// `--title`, else the subject of the branch's only commit, else the branch's name.
pub fn title_of(title: Option<&str>, subjects: &[String], branch: &str) -> String {
    match (title.filter(|t| !t.trim().is_empty()), subjects) {
        (Some(title), _) => title.to_owned(),
        (None, [only]) => only.clone(),
        (None, _) => branch.to_owned(),
    }
}

/// `--description` unless blank, else one `- <subject>` line per commit of the branch.
pub fn description_of(description: Option<&str>, subjects: &[String]) -> String {
    match description.filter(|d| !d.trim().is_empty()) {
        Some(description) => description.to_owned(),
        None => subjects
            .iter()
            .map(|s| format!("- {s}"))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// GitLab's own (already sanitized) message when it refused, else fixed text; the project in
/// front, since the agent chose `origin`.
fn forge_error(project: &str, error: &ForgeError) -> MrRefused {
    let message = match error {
        ForgeError::Rejected(status, message) => format!("GitLab refused ({status}): {message}"),
        other => other.to_string(),
    };
    refused(ErrorCode::Forge, format!("{project}: {message}"))
}

/// The answer, its URL without control characters: GitLab's answer is printed in a terminal.
fn result(url: &str, created: bool, project: String) -> MrOpenResult {
    MrOpenResult {
        url: url.chars().filter(|c| !c.is_control()).collect(),
        created,
        project,
    }
}

fn refused(code: ErrorCode, message: impl Into<String>) -> MrRefused {
    api_error(code, message).into()
}

fn api_error(code: ErrorCode, message: impl Into<String>) -> ApiError {
    ApiError {
        code,
        message: message.into(),
    }
}

/// A git refusal's code; anything else git says is `Git`.
pub fn git_error(error: GitError) -> ApiError {
    let code = match error {
        GitError::NotInRepo => ErrorCode::NotInRepo,
        GitError::DetachedHead => ErrorCode::DetachedHead,
        GitError::NoDefaultBranch => ErrorCode::NoDefaultBranch,
        GitError::DefaultBranch => ErrorCode::DefaultBranch,
        GitError::NoOrigin => ErrorCode::NoOrigin,
        GitError::Failed(_) => ErrorCode::Git,
    };
    api_error(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subjects(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn title_prefers_the_flag_then_the_only_commit() {
        let one = subjects(&["add room 12"]);
        let two = subjects(&["add room 12", "add the spa"]);
        assert_eq!(title_of(Some("Rooms"), &one, "fix-rooms"), "Rooms");
        assert_eq!(title_of(Some("  "), &one, "fix-rooms"), "add room 12");
        assert_eq!(title_of(None, &one, "fix-rooms"), "add room 12");
        assert_eq!(title_of(None, &two, "fix-rooms"), "fix-rooms");
        assert_eq!(title_of(None, &[], "fix-rooms"), "fix-rooms");
    }

    #[test]
    fn description_lists_the_commits() {
        let two = subjects(&["add room 12", "add the spa"]);
        assert_eq!(description_of(None, &two), "- add room 12\n- add the spa");
        assert_eq!(description_of(Some("Spa"), &two), "Spa");
        assert_eq!(
            description_of(Some(" \n "), &two),
            "- add room 12\n- add the spa"
        );
        assert_eq!(description_of(None, &[]), "");
    }

    #[test]
    fn forge_errors_name_the_project() {
        let project = "gitlab.example.invalid/hotel-vaulnaire/demo";
        let rejected = ForgeError::Rejected(409, "Another open merge request exists".into());
        let error = forge_error(project, &rejected).error;
        assert_eq!(error.code, ErrorCode::Forge);
        assert_eq!(
            error.message,
            format!("{project}: GitLab refused (409): Another open merge request exists")
        );
        let error = forge_error(project, &ForgeError::Network).error;
        assert_eq!(error.message, format!("{project}: could not reach GitLab"));
    }

    #[test]
    fn the_url_loses_control_characters() {
        let url = "https://gitlab.example.invalid/a/-/merge_requests/1\u{1b}[2J";
        assert_eq!(
            result(url, true, String::new()).url,
            "https://gitlab.example.invalid/a/-/merge_requests/1[2J"
        );
    }
}
