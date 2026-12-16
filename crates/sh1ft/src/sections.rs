//! How the sidebar sorts what it shows: agents by what they need from you, tabs by folder.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use sh1ft_hc::Status;

use crate::sidebar::URGENCY;
use crate::tab::Tab;
use crate::workspace::{Pane, Workspace, display_title};

/// Where an agent goes in the agents view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Section {
    /// Blocked on you, or done or failed since you last looked.
    Attention,
    Working,
    /// Done and seen, or idle.
    Settled,
}

/// None: no status, not an agent; the agents view hides it.
pub(crate) fn section(status: Option<&Status>, unseen: bool) -> Option<Section> {
    Some(match status?.state.as_str() {
        "blocked" => Section::Attention,
        "done" | "error" if unseen => Section::Attention,
        "working" => Section::Working,
        _ => Section::Settled,
    })
}

/// What in these tabs waits for the user, the most urgent first.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the task rows use it again once the task view lands"
    )
)]
pub(crate) fn waiting<'a>(ws: &'a Workspace, tabs: &[usize]) -> Option<&'a str> {
    let states = tabs
        .iter()
        .filter_map(|&i| ws.tabs.get(i))
        .flat_map(|tab| tab.leaves())
        .filter_map(|address| ws.pane(address))
        .filter(|p| section(p.status.as_ref(), p.unseen) == Some(Section::Attention))
        .map(|p| p.status.as_ref().map(|s| s.state.as_str()));
    crate::sidebar::urgent(states)
}

/// The next pane that waits for the user after the focused one, in tab order, round again
/// from the first.
pub(crate) fn next_waiting(ws: &Workspace) -> Option<String> {
    let order: Vec<&str> = ws.tabs.iter().flat_map(|t| t.leaves()).collect();
    let start = ws
        .focused_address()
        .and_then(|f| order.iter().position(|a| *a == f))
        .map_or(0, |at| at + 1);
    let waits = |address: &&&str| {
        ws.pane(address)
            .is_some_and(|p| section(p.status.as_ref(), p.unseen) == Some(Section::Attention))
    };
    order[start..]
        .iter()
        .chain(&order[..start])
        .find(waits)
        .map(|a| (*a).to_owned())
}

/// The panes that report a status, section by section, in tab order.
pub(crate) fn agent_sections(ws: &Workspace) -> Vec<(Section, Vec<&Pane>)> {
    let mut sections =
        [Section::Attention, Section::Working, Section::Settled].map(|s| (s, Vec::new()));
    let panes = ws
        .tabs
        .iter()
        .flat_map(|t| t.leaves())
        .filter_map(|a| ws.pane(a));
    for pane in panes {
        if let Some(found) = section(pane.status.as_ref(), pane.unseen) {
            sections
                .iter_mut()
                .find(|(s, _)| *s == found)
                .expect("every section is listed")
                .1
                .push(pane);
        }
    }
    sections.into_iter().collect()
}

/// The tasks the sidebar lists, by id in tab order, section by section.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TaskSections {
    pub attention: Vec<u64>,
    /// No pane of the task reports a status.
    pub shells: Vec<u64>,
    pub working: Vec<u64>,
    pub settled: Vec<u64>,
}

/// Each task goes where its most urgent agent goes; a task without one is a shell.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
pub(crate) fn task_sections(ws: &Workspace) -> TaskSections {
    let mut out = TaskSections::default();
    for tab in &ws.tabs {
        let list = match agent_pane(ws, tab).and_then(|p| section(p.status.as_ref(), p.unseen)) {
            Some(Section::Attention) => &mut out.attention,
            Some(Section::Working) => &mut out.working,
            Some(Section::Settled) => &mut out.settled,
            None => &mut out.shells,
        };
        list.push(tab.id);
    }
    out
}

/// The pane a task's row speaks for: its most urgent pane with a status (Attention, Working,
/// Settled, then blocked, error, working, done, idle), the first in the task's order on a tie.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
fn agent_pane<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    const SECTIONS: [Section; 3] = [Section::Attention, Section::Working, Section::Settled];
    tab.leaves()
        .into_iter()
        .filter_map(|a| ws.pane(a))
        .filter_map(|pane| {
            let found = section(pane.status.as_ref(), pane.unseen)?;
            let section_rank = SECTIONS.iter().position(|s| *s == found)?;
            let state = pane.status.as_ref().map(|s| s.state.as_str());
            let state_rank = URGENCY
                .iter()
                .position(|u| Some(*u) == state)
                .unwrap_or(URGENCY.len());
            Some(((section_rank, state_rank), pane))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, pane)| pane)
}

/// How a row's state reads: its color in the sidebar.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowState {
    Waiting,
    Done,
    Failed,
    Quiet,
}

/// What the sidebar says about a task, read from the workspace alone: no disk, no git.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskRow {
    /// The repository folder's name, `No project` without one.
    pub repo: String,
    /// `Waiting <age>`, `Done`, `Failed`, else the agent's age; empty for a shell.
    pub state: String,
    pub state_kind: RowState,
    /// `⌘<n>` for a task numbered 1 to 9.
    pub key: Option<String>,
    pub title: String,
    /// The branch, else the checkout's folder.
    pub place: String,
    /// `MR !<n>` once one is open from the checkout, else `<n> panes` past one.
    pub fact: Option<String>,
    /// The agent's name, as [`agent_name`] spells it.
    pub agent: Option<String>,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
pub(crate) fn task_row(ws: &Workspace, tab: &Tab, now_ms: u64, home: Option<&Path>) -> TaskRow {
    let agent = agent_pane(ws, tab);
    let pane = agent.or_else(|| ws.pane(&tab.focused));
    let project = pane.and_then(|p| p.project.as_ref());
    let (state, state_kind) =
        agent.map_or((String::new(), RowState::Quiet), |p| row_state(p, now_ms));
    let status = agent.and_then(|p| p.status.as_ref());
    let title = status
        .map(|s| s.title.clone())
        .filter(|t| !t.is_empty())
        .or_else(|| pane.map(|p| display_title(p, None)))
        .unwrap_or_default();
    let place = project.and_then(|p| p.branch.clone()).unwrap_or_else(|| {
        let folder = project
            .map(|p| p.checkout.as_path())
            .or_else(|| pane.and_then(|p| p.cwd.as_deref()));
        folder_label(folder, home)
    });
    let leaves = tab.leaves().len();
    let fact = project
        .and_then(|p| ws.mrs.get(&(p.checkout.clone(), p.branch.clone()?)))
        .map(|iid| format!("MR !{iid}"))
        .or_else(|| (leaves > 1).then(|| format!("{leaves} panes")));
    TaskRow {
        repo: project.map_or_else(|| "No project".into(), |p| repo_name(&p.repo, home)),
        state,
        state_kind,
        key: (1..=9)
            .contains(&tab.number)
            .then(|| format!("⌘{}", tab.number)),
        title,
        place,
        fact,
        agent: status
            .map(|s| agent_name(&s.app))
            .filter(|name| !name.is_empty()),
    }
}

/// A repository's name: its folder's, even at home; [`folder_label`] for a folder without one.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
fn repo_name(repo: &Path, home: Option<&Path>) -> String {
    let folder = repo_folder(repo);
    folder.file_name().map_or_else(
        || folder_label(Some(&folder), home),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A pane's state as its row says it: blocked waits, an unseen ending shows, else its age.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
fn row_state(pane: &Pane, now_ms: u64) -> (String, RowState) {
    let ago = pane
        .since
        .map(|since| age(Duration::from_millis(now_ms.saturating_sub(since))));
    match pane.status.as_ref().map(|s| s.state.as_str()) {
        Some("blocked") => (
            ago.map_or_else(|| "Waiting".into(), |ago| format!("Waiting {ago}")),
            RowState::Waiting,
        ),
        Some("done") if pane.unseen => ("Done".into(), RowState::Done),
        Some("error") if pane.unseen => ("Failed".into(), RowState::Failed),
        _ => (ago.unwrap_or_default(), RowState::Quiet),
    }
}

/// An agent's name from its OSC 7501 `app`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
pub(crate) fn agent_name(app: &str) -> String {
    if app.starts_with("claude") {
        "Claude Code".into()
    } else if app.starts_with("codex") {
        "Codex".into()
    } else if app.starts_with("vibe") || app.starts_with("mistral") {
        "Vibe".into()
    } else {
        app.into()
    }
}

/// How long ago, as a row's corner shows it: `now`, then minutes, hours, days.
pub(crate) fn age(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// A project's badge: the first letters of its name's first two words, else its first two
/// letters, upper case.
pub(crate) fn initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(['.', '-', '_', ' '])
        .filter(|w| !w.is_empty())
        .collect();
    let letters: String = match words.as_slice() {
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
        _ => name.chars().take(2).collect(),
    };
    letters.to_uppercase()
}

/// What an agent's card says it is doing.
pub(crate) fn state_label(status: &Status) -> String {
    match (status.state.as_str(), status.kind.as_deref()) {
        ("blocked", Some(kind)) if !kind.is_empty() => format!("Needs {kind}"),
        ("blocked", _) => "Needs you".into(),
        ("working", _) => "Working".into(),
        ("done", _) => "Done".into(),
        ("error", _) => "Failed".into(),
        ("idle", _) => "Idle".into(),
        (other, _) => other.into(),
    }
}

/// The provider icon of an agent's OSC 7501 `app`.
pub(crate) fn provider_icon(app: &str) -> &'static str {
    if app.starts_with("claude") {
        "icons/claude.svg"
    } else if app.starts_with("codex") {
        "icons/openai.svg"
    } else {
        "icons/bot.svg"
    }
}

/// Where a folder sits: its checkout, and the repository the checkout shares with its
/// worktrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// The nearest folder up with a `.git` entry, else the folder itself.
    pub checkout: PathBuf,
    /// The git folder every worktree of the repository shares; the checkout itself outside git.
    pub repo: PathBuf,
    /// The checkout's branch, else its commit's short hash; None outside git.
    pub branch: Option<String>,
}

pub(crate) fn project(cwd: &Path) -> Project {
    let Some(checkout) = cwd.ancestors().find(|dir| dir.join(".git").exists()) else {
        return Project {
            checkout: cwd.to_path_buf(),
            repo: cwd.to_path_buf(),
            branch: None,
        };
    };
    let dot_git = checkout.join(".git");
    let repo = if dot_git.is_dir() {
        real(&dot_git)
    } else {
        common_dir(&dot_git).unwrap_or(dot_git)
    };
    Project {
        checkout: checkout.to_path_buf(),
        repo,
        branch: branch(checkout),
    }
}

/// The branch `checkout` is on, from its `HEAD`; a detached one gives its short hash.
pub(crate) fn branch(checkout: &Path) -> Option<String> {
    let dot_git = checkout.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        own_git_dir(&dot_git)?
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(name) => {
            let name = name.trim();
            Some(name.strip_prefix("refs/heads/").unwrap_or(name).to_owned())
        }
        None => Some(head.chars().take(7).collect()).filter(|h: &String| !h.is_empty()),
    }
}

/// A worktree's own git folder, as its `.git` file names it (`gitdir: …`).
fn own_git_dir(dot_git: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    Some(dot_git.parent()?.join(gitdir))
}

/// A worktree's `.git` file names its own git folder (`gitdir: …`), whose `commondir` file
/// names the folder the repository's worktrees share. Read as git lays them out, no git run.
fn common_dir(dot_git: &Path) -> Option<PathBuf> {
    let gitdir = own_git_dir(dot_git)?;
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    Some(real(&lexical(&gitdir.join(common.trim()))))
}

/// The path with its links followed: git writes a worktree's paths resolved, a shell may sit
/// in the main checkout through a link, and both must name one repository.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// `path` with its `.` and `..` folded, without following links: the same folder spelled the
/// same way as its main checkout's.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The folder that names a repository: the one holding its `.git`, else the repository itself
/// (a bare repository, or a folder outside git).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "Task 5: the sidebar draws the task rows")
)]
fn repo_folder(repo: &Path) -> PathBuf {
    match (repo.file_name(), repo.parent()) {
        (Some(name), Some(parent)) if name == ".git" => parent.to_path_buf(),
        _ => repo.to_path_buf(),
    }
}

/// A group's name: the folder's last component, `~` for the home folder.
pub(crate) fn folder_label(root: Option<&Path>, home: Option<&Path>) -> String {
    let Some(root) = root else {
        return "No folder".into();
    };
    if home == Some(root) {
        return "~".into();
    }
    root.file_name().map_or_else(
        || root.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use sh1ft_hc::{CoreEvent, TerminalInfo};

    use super::*;

    fn status(state: &str) -> Status {
        Status {
            state: state.into(),
            ..Status::default()
        }
    }

    #[test]
    fn agents_needing_you_go_to_attention() {
        assert_eq!(
            section(Some(&status("blocked")), false),
            Some(Section::Attention)
        );
        assert_eq!(
            section(Some(&status("done")), true),
            Some(Section::Attention)
        );
        assert_eq!(
            section(Some(&status("error")), true),
            Some(Section::Attention)
        );
    }

    #[test]
    fn seen_or_idle_agents_settle() {
        assert_eq!(
            section(Some(&status("done")), false),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("error")), false),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("idle")), false),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("whatever")), false),
            Some(Section::Settled)
        );
    }

    #[test]
    fn working_agents_work_and_plain_shells_hide() {
        assert_eq!(
            section(Some(&status("working")), true),
            Some(Section::Working)
        );
        assert_eq!(section(None, false), None);
    }

    /// A repository at `main` with a worktree at `tree`, as `git worktree add` lays them out.
    fn repo_with_worktree(dir: &Path) -> (PathBuf, PathBuf) {
        let main = dir.join("main");
        let tree = dir.join("tree");
        let admin = main.join(".git/worktrees/tree");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::create_dir_all(main.join("src")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        (main, tree)
    }

    #[test]
    fn a_checkout_knows_its_branch() {
        let dir = tempfile::tempdir().unwrap();
        let (main, tree) = repo_with_worktree(dir.path());
        std::fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            main.join(".git/worktrees/tree/HEAD"),
            "ref: refs/heads/feat/sidebar\n",
        )
        .unwrap();
        assert_eq!(branch(&main).as_deref(), Some("main"));
        assert_eq!(branch(&tree).as_deref(), Some("feat/sidebar"));
        assert_eq!(project(&tree).branch.as_deref(), Some("feat/sidebar"));
        std::fs::write(
            main.join(".git/HEAD"),
            "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b\n",
        )
        .unwrap();
        assert_eq!(branch(&main).as_deref(), Some("1a2b3c4"), "detached");
        assert_eq!(branch(&dir.path().join("nowhere")), None);
    }

    #[test]
    fn a_folder_belongs_to_its_nearest_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let (main, _) = repo_with_worktree(dir.path());
        assert_eq!(
            project(&main.join("src")),
            Project {
                checkout: main.clone(),
                repo: main.join(".git").canonicalize().unwrap(),
                branch: None,
            }
        );
        let plain = dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(
            project(&plain),
            Project {
                checkout: plain.clone(),
                repo: plain,
                branch: None,
            }
        );
    }

    #[test]
    fn a_worktree_shares_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let (main, tree) = repo_with_worktree(dir.path());
        let found = project(&tree);
        assert_eq!(found.checkout, tree);
        assert_eq!(found.repo, project(&main).repo);
    }

    #[test]
    fn a_checkout_reached_through_a_link_shares_its_worktrees_repository() {
        let dir = tempfile::tempdir().unwrap();
        let (main, tree) = repo_with_worktree(dir.path());
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&main, &link).unwrap();
        assert_eq!(project(&link.join("src")).repo, project(&tree).repo);
    }

    #[test]
    fn a_broken_git_file_is_its_own_repository() {
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join(".git"), "not a gitdir line").unwrap();
        assert_eq!(project(&tree).repo, tree.join(".git"));
    }

    fn terminal(address: &str, cwd: Option<&Path>, state: Option<&str>) -> TerminalInfo {
        TerminalInfo {
            address: address.into(),
            state: "live".into(),
            cwd: cwd.map(Path::to_path_buf),
            status: state.map(status),
            ..TerminalInfo::default()
        }
    }

    #[test]
    fn the_next_agent_waiting_comes_round() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, Some("blocked")),
            terminal("b", None, Some("working")),
            terminal("c", None, Some("blocked")),
        ]));
        ws.focus("b");
        assert_eq!(next_waiting(&ws).as_deref(), Some("c"));
        ws.focus("c");
        assert_eq!(next_waiting(&ws).as_deref(), Some("a"), "round again");
        ws.focus("a");
        assert_eq!(next_waiting(&ws).as_deref(), Some("c"));
        let mut calm = Workspace::default();
        calm.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        assert_eq!(next_waiting(&calm), None);
    }

    #[test]
    fn a_folded_folder_shows_what_waits_inside() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, Some("working")),
            terminal("b", None, Some("done")),
            terminal("c", None, Some("blocked")),
        ]));
        assert_eq!(
            waiting(&ws, &[0, 1]),
            None,
            "working, and done before launch"
        );
        assert_eq!(waiting(&ws, &[0, 1, 2]), Some("blocked"));
        ws.focus("a");
        ws.apply(&CoreEvent::Status {
            terminal: "b".into(),
            status: Some(status("error")),
        });
        assert_eq!(waiting(&ws, &[0, 1]), Some("error"), "ended off screen");
        assert_eq!(waiting(&ws, &[0, 2]), Some("blocked"), "blocked first");
    }

    #[test]
    fn agents_sort_into_sections_in_tab_order() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("shell", None, None),
            terminal("a", None, Some("working")),
            terminal("b", None, Some("blocked")),
            terminal("c", None, Some("idle")),
            terminal("d", None, Some("working")),
        ]));
        let names =
            |panes: &Vec<&Pane>| panes.iter().map(|p| p.address.clone()).collect::<Vec<_>>();
        let sections: Vec<(Section, Vec<String>)> = agent_sections(&ws)
            .iter()
            .map(|(s, panes)| (*s, names(panes)))
            .collect();
        assert_eq!(
            sections,
            [
                (Section::Attention, vec!["b".to_owned()]),
                (Section::Working, vec!["a".to_owned(), "d".to_owned()]),
                (Section::Settled, vec!["c".to_owned()]),
            ]
        );
    }

    /// The workspace's tabs, merged into the first one: `a` stays, the others join it.
    fn one_task(ws: &mut Workspace, others: &[&str]) {
        let to = ws.tabs[0].id;
        for leaf in others {
            assert!(ws.move_leaf(leaf, to), "{leaf} joins");
        }
    }

    fn sorted(ws: &Workspace) -> [Vec<u64>; 4] {
        let s = task_sections(ws);
        [s.attention, s.shells, s.working, s.settled]
    }

    #[test]
    fn a_task_goes_where_its_most_urgent_agent_is() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, Some("working")),
            terminal("b", None, Some("blocked")),
            terminal("c", None, Some("working")),
        ]));
        let (first, third) = (ws.tabs[0].id, ws.tabs[2].id);
        one_task(&mut ws, &["b"]);
        assert_eq!(sorted(&ws), [vec![first], vec![], vec![third], vec![]]);
    }

    #[test]
    fn a_task_without_an_agent_is_a_shell() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, None),
            terminal("b", None, Some("idle")),
        ]));
        let (first, second) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(sorted(&ws), [vec![], vec![first], vec![], vec![second]]);
        let row = task_row(&ws, &ws.tabs[0], 0, None);
        assert_eq!(row.state, "");
        assert_eq!(row.state_kind, RowState::Quiet);
        assert_eq!(row.agent, None);
        assert_eq!(row.title, "a", "the focused pane's title");
    }

    #[test]
    fn a_row_says_waiting_with_its_age() {
        let now = 10_000_000;
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            status_ms: Some(now - 4 * 60_000),
            status: Some(Status {
                state: "blocked".into(),
                app: "claude-code".into(),
                title: "Fix the login".into(),
                ..Status::default()
            }),
            ..terminal("a", None, None)
        }]));
        ws.tabs[0].number = 2;
        let row = task_row(&ws, &ws.tabs[0], now, None);
        assert_eq!(row.state, "Waiting 4m");
        assert_eq!(row.state_kind, RowState::Waiting);
        assert_eq!(row.key.as_deref(), Some("⌘2"));
        assert_eq!(row.title, "Fix the login");
        assert_eq!(row.agent.as_deref(), Some("Claude Code"));
    }

    #[test]
    fn a_row_says_done_or_failed_until_seen_then_its_age() {
        let now = 10_000_000;
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, None),
            terminal("b", None, Some("working")),
        ]));
        ws.focus("a");
        for (state, label, kind) in [
            ("done", "Done", RowState::Done),
            ("error", "Failed", RowState::Failed),
        ] {
            ws.apply(&CoreEvent::Status {
                terminal: "b".into(),
                status: Some(status(state)),
            });
            let row = task_row(&ws, &ws.tabs[1], now, None);
            assert_eq!((row.state.as_str(), row.state_kind), (label, kind));
        }
        ws.panes[1].since = Some(now - 2 * 3_600_000);
        ws.panes[1].unseen = false;
        let row = task_row(&ws, &ws.tabs[1], now, None);
        assert_eq!(
            (row.state.as_str(), row.state_kind),
            ("2h", RowState::Quiet)
        );
    }

    #[test]
    fn a_row_counts_its_panes() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, None),
            terminal("b", None, None),
            terminal("c", None, None),
        ]));
        one_task(&mut ws, &["b", "c"]);
        ws.focus("c");
        assert!(ws.minimize_focused());
        assert_eq!(ws.tabs[0].shelf.len(), 1);
        assert_eq!(
            task_row(&ws, &ws.tabs[0], 0, None).fact.as_deref(),
            Some("3 panes")
        );
        let mut alone = Workspace::default();
        alone.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        assert_eq!(task_row(&alone, &alone.tabs[0], 0, None).fact, None);
    }

    fn with_project(ws: &mut Workspace, address: &str, project: Project) {
        let pane = ws.panes.iter_mut().find(|p| p.address == address).unwrap();
        pane.project = Some(project);
    }

    #[test]
    fn a_merge_request_wins_over_the_pane_count() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, Some("working")),
            terminal("b", None, None),
        ]));
        one_task(&mut ws, &["b"]);
        with_project(
            &mut ws,
            "a",
            Project {
                checkout: "/w/vaulnaire-feat".into(),
                repo: "/w/vaulnaire/.git".into(),
                branch: Some("feat/rooms".into()),
            },
        );
        assert_eq!(
            task_row(&ws, &ws.tabs[0], 0, None).fact.as_deref(),
            Some("2 panes")
        );
        ws.mrs
            .insert(("/w/vaulnaire-feat".into(), "feat/rooms".into()), 14);
        let row = task_row(&ws, &ws.tabs[0], 0, None);
        assert_eq!(row.fact.as_deref(), Some("MR !14"));
        assert_eq!(row.repo, "vaulnaire");
        assert_eq!(row.place, "feat/rooms");
        with_project(
            &mut ws,
            "a",
            Project {
                checkout: "/w/plain".into(),
                repo: "/w/plain".into(),
                branch: None,
            },
        );
        let row = task_row(&ws, &ws.tabs[0], 0, None);
        assert_eq!(row.place, "plain", "no branch: the checkout's folder");
    }

    #[test]
    fn a_repository_at_home_reads_its_folder_name() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        with_project(
            &mut ws,
            "a",
            Project {
                checkout: "/Users/me".into(),
                repo: "/Users/me/.git".into(),
                branch: Some("main".into()),
            },
        );
        let row = task_row(&ws, &ws.tabs[0], 0, Some(Path::new("/Users/me")));
        assert_eq!(row.repo, "me");
    }

    #[test]
    fn a_merge_request_belongs_to_its_branch() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        let on = |branch: &str| Project {
            checkout: "/w/vaulnaire".into(),
            repo: "/w/vaulnaire/.git".into(),
            branch: Some(branch.into()),
        };
        with_project(&mut ws, "a", on("feat/rooms"));
        ws.mrs
            .insert(("/w/vaulnaire".into(), "feat/rooms".into()), 14);
        assert_eq!(
            task_row(&ws, &ws.tabs[0], 0, None).fact.as_deref(),
            Some("MR !14")
        );
        with_project(&mut ws, "a", on("fix/spa"));
        assert_eq!(task_row(&ws, &ws.tabs[0], 0, None).fact, None);
    }

    #[test]
    fn a_row_without_a_project_says_so() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        let row = task_row(&ws, &ws.tabs[0], 0, None);
        assert_eq!(row.repo, "No project");
        assert_eq!(row.place, folder_label(None, None));
        assert_eq!(row.key.as_deref(), Some("⌘1"), "numbered on arrival");
        for number in [0, 10] {
            ws.tabs[0].number = number;
            assert_eq!(task_row(&ws, &ws.tabs[0], 0, None).key, None, "{number}");
        }
    }

    #[test]
    fn agent_names() {
        assert_eq!(agent_name("claude-code"), "Claude Code");
        assert_eq!(agent_name("claude"), "Claude Code");
        assert_eq!(agent_name("codex"), "Codex");
        assert_eq!(agent_name("codex-cli"), "Codex");
        assert_eq!(agent_name("vibe"), "Vibe");
        assert_eq!(agent_name("mistral-vibe"), "Vibe");
        assert_eq!(agent_name("aider"), "aider");
    }

    #[test]
    fn a_repository_is_named_after_the_folder_holding_its_git() {
        assert_eq!(repo_folder(Path::new("/x/proj/.git")), Path::new("/x/proj"));
        assert_eq!(
            repo_folder(Path::new("/x/bare.git")),
            Path::new("/x/bare.git")
        );
    }

    #[test]
    fn ages_read_like_a_feed() {
        let s = Duration::from_secs;
        assert_eq!(age(s(0)), "now");
        assert_eq!(age(s(59)), "now");
        assert_eq!(age(s(60)), "1m");
        assert_eq!(age(s(48 * 60 + 30)), "48m");
        assert_eq!(age(s(3600)), "1h");
        assert_eq!(age(s(23 * 3600 + 3599)), "23h");
        assert_eq!(age(s(2 * 86_400)), "2d");
    }

    #[test]
    fn project_badges() {
        assert_eq!(initials("sonum.altelis.com"), "SA");
        assert_eq!(initials("sh1ft"), "SH");
        assert_eq!(initials("grand-line"), "GL");
        assert_eq!(initials("my_app"), "MA");
        assert_eq!(initials("x"), "X");
        assert_eq!(initials("~"), "~");
        assert_eq!(initials("été"), "ÉT");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn state_labels() {
        let blocked = Status {
            state: "blocked".into(),
            kind: Some("permission".into()),
            ..Status::default()
        };
        assert_eq!(state_label(&blocked), "Needs permission");
        assert_eq!(state_label(&status("blocked")), "Needs you");
        assert_eq!(state_label(&status("working")), "Working");
        assert_eq!(state_label(&status("done")), "Done");
        assert_eq!(state_label(&status("error")), "Failed");
        assert_eq!(state_label(&status("idle")), "Idle");
        assert_eq!(state_label(&status("odd")), "odd");
    }

    #[test]
    fn agents_get_their_provider_icon() {
        assert_eq!(provider_icon("claude-code"), "icons/claude.svg");
        assert_eq!(provider_icon("codex"), "icons/openai.svg");
        assert_eq!(provider_icon("codex-cli"), "icons/openai.svg");
        assert_eq!(provider_icon("mistral-vibe"), "icons/bot.svg");
        assert_eq!(provider_icon(""), "icons/bot.svg");
    }

    #[test]
    fn folder_labels() {
        let home = Path::new("/Users/me");
        assert_eq!(
            folder_label(Some(Path::new("/Users/me/code/sh1ft")), Some(home)),
            "sh1ft"
        );
        assert_eq!(folder_label(Some(home), Some(home)), "~");
        assert_eq!(folder_label(Some(Path::new("/")), Some(home)), "/");
        assert_eq!(folder_label(None, Some(home)), "No folder");
    }
}
