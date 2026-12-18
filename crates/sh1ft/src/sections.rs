//! How the sidebar sorts what it shows: agents by what they need from you, tabs by folder.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use gpui::Hsla;
use sh1ft_hc::Status;

use crate::diff::review::sanitize;
use crate::keymap::KeymapView;
use crate::sidebar::URGENCY;
use crate::tab::Tab;
use crate::theme::Chrome;
use crate::workspace::{Pane, Workspace, display_title, is_agent_program};

/// Where an agent goes in the agents view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Section {
    /// Blocked on you, done or failed since you last looked, or idle before its first turn.
    Attention,
    Working,
    /// Done and seen, or idle once it has worked.
    Settled,
}

/// None: no status, not an agent; the agents view hides it. `worked`: the agent has run a turn
/// since its pane appeared ([`Pane::worked`]); idle before that, it waits for its first prompt.
pub(crate) fn section(status: Option<&Status>, unseen: bool, worked: bool) -> Option<Section> {
    Some(match status?.state.as_str() {
        "blocked" => Section::Attention,
        "done" | "error" if unseen => Section::Attention,
        "working" => Section::Working,
        "idle" if !worked => Section::Attention,
        _ => Section::Settled,
    })
}

/// Where a pane's agent goes, from its status and what the pane remembers.
pub(crate) fn pane_section(pane: &Pane) -> Option<Section> {
    section(pane.status.as_ref(), pane.unseen, pane.worked)
}

/// An agent idle since its pane appeared: started, never given anything to do.
pub(crate) fn awaits_first_prompt(pane: &Pane) -> bool {
    !pane.worked && pane.status.as_ref().is_some_and(|s| s.state == "idle")
}

/// The next pane that waits for the user after the focused one, in tab order (each task's own
/// panes, then its child agents), round again from the first.
pub(crate) fn next_waiting(ws: &Workspace) -> Option<String> {
    let children = ws.children_by_task();
    let order: Vec<&str> = ws
        .tabs
        .iter()
        .flat_map(|t| task_agents(ws, t, kids(&children, t)).map(|p| p.address.as_str()))
        .collect();
    let start = ws
        .focused_address()
        .and_then(|f| order.iter().position(|a| *a == f))
        .map_or(0, |at| at + 1);
    let waits = |address: &&&str| {
        ws.pane(address)
            .is_some_and(|p| pane_section(p) == Some(Section::Attention))
    };
    order[start..]
        .iter()
        .chain(&order[..start])
        .find(waits)
        .map(|a| (*a).to_owned())
}

/// The pane of task `id` that waits for the user, the most urgent one, its child agents among
/// them: a click on its row brings it in front.
pub(crate) fn waiting_in(ws: &Workspace, id: u64) -> Option<String> {
    let tab = ws.tabs.iter().find(|t| t.id == id)?;
    most_urgent(task_agents(ws, tab, &ws.children_of(id)))
        .filter(|p| pane_section(p) == Some(Section::Attention))
        .map(|p| p.address.clone())
}

/// The panes that report a status, section by section, in tab order: each task's own panes,
/// then its live child agents as [`task_agents`] counts them.
pub(crate) fn agent_sections(ws: &Workspace) -> Vec<(Section, Vec<&Pane>)> {
    let mut sections =
        [Section::Attention, Section::Working, Section::Settled].map(|s| (s, Vec::new()));
    let children = ws.children_by_task();
    let panes = ws
        .tabs
        .iter()
        .flat_map(|t| task_agents(ws, t, kids(&children, t)));
    for pane in panes {
        if let Some(found) = pane_section(pane) {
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TaskSections {
    pub attention: Vec<u64>,
    /// No pane of the task reports a status.
    pub shells: Vec<u64>,
    pub working: Vec<u64>,
    pub settled: Vec<u64>,
}

impl TaskSections {
    /// Every task, in the sidebar's order: needs you, shells, working, settled.
    pub(crate) fn ordered(&self) -> impl Iterator<Item = u64> + '_ {
        [&self.attention, &self.shells, &self.working, &self.settled]
            .into_iter()
            .flatten()
            .copied()
    }
}

/// Each task goes where its most urgent agent goes, its live child agents counted; a task
/// without one is a shell. A command never moves its task.
pub(crate) fn task_sections(ws: &Workspace) -> TaskSections {
    task_sections_in(ws, &ws.children_by_task())
}

/// [`task_sections`] with the tasks' children already read.
pub(crate) fn task_sections_in(ws: &Workspace, children: &ChildrenByTask) -> TaskSections {
    let mut out = TaskSections::default();
    for tab in &ws.tabs {
        let agents = task_agents(ws, tab, kids(children, tab));
        let list = match most_urgent(agents).and_then(pane_section) {
            Some(Section::Attention) => &mut out.attention,
            Some(Section::Working) => &mut out.working,
            Some(Section::Settled) => &mut out.settled,
            None => &mut out.shells,
        };
        list.push(tab.id);
    }
    out
}

/// The task's own panes: its leaves that are not children, in its tree or on its shelf.
fn own_panes<'a>(ws: &'a Workspace, tab: &Tab) -> Vec<&'a Pane> {
    tab.leaves()
        .into_iter()
        .filter(|a| !ws.is_child(a))
        .filter_map(|a| ws.pane(a))
        .collect()
}

/// The pane a task's row speaks for: the most urgent of the task's own panes with a status
/// (Attention, Working, Settled, then blocked, error, working, done, idle), the first in the
/// task's order on a tie; never a child.
pub(crate) fn own_agent<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    most_urgent(own_panes(ws, tab).into_iter())
}

/// The task's own terminal without an agent: [`focused_terminal`] unless it is a child, else
/// the task's first own terminal.
pub(crate) fn own_terminal<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    focused_terminal(ws, tab)
        .filter(|p| !ws.is_child(&p.address))
        .or_else(|| own_panes(ws, tab).into_iter().next())
}

/// Every task's children, by task id, as [`Workspace::children_by_task`] reads them.
pub(crate) type ChildrenByTask<'a> = HashMap<u64, Vec<&'a Pane>>;

/// The children of `tab` in `children`, none when it has none.
pub(crate) fn kids<'m, 'a>(children: &'m ChildrenByTask<'a>, tab: &Tab) -> &'m [&'a Pane] {
    children.get(&tab.id).map_or(&[], Vec::as_slice)
}

/// A task's own panes, then its live child agents (`children`): what decides where the task
/// goes. A child needs you only when blocked, open or on the shelf: its parent prompts it and
/// hears of its endings, so idle before its first turn or an unseen ending do not count.
fn task_agents<'a>(
    ws: &'a Workspace,
    tab: &Tab,
    children: &[&'a Pane],
) -> impl Iterator<Item = &'a Pane> {
    let children = children
        .iter()
        .copied()
        .filter(|p| p.agent && !p.finished)
        .filter(|p| pane_section(p) != Some(Section::Attention) || child_waits(p));
    own_panes(ws, tab).into_iter().chain(children)
}

/// Whether a child waits for the user: blocked, the only state that holds its task in "Needs
/// you".
pub(crate) fn child_waits(pane: &Pane) -> bool {
    pane.status.as_ref().is_some_and(|s| s.state == "blocked")
}

/// The pane whose state a task's row shows: the most urgent of the task's own panes and its
/// waiting children ([`waiting_children`]). A child never speaks for the row unless it waits,
/// so a row on a child always means `N children waiting`.
fn row_agent<'a>(ws: &'a Workspace, tab: &Tab, children: &[&'a Pane]) -> Option<&'a Pane> {
    most_urgent(
        own_panes(ws, tab)
            .into_iter()
            .chain(waiting_children(children)),
    )
}

/// A task's live child agents that wait for the user (blocked), open or on the shelf.
fn waiting_children<'a>(children: &[&'a Pane]) -> impl Iterator<Item = &'a Pane> {
    children
        .iter()
        .copied()
        .filter(|p| p.agent && !p.finished && child_waits(p))
}

/// The most urgent of `panes` with a status, the first on a tie.
fn most_urgent<'a>(panes: impl Iterator<Item = &'a Pane>) -> Option<&'a Pane> {
    panes
        .filter(|p| p.status.is_some())
        .min_by_key(|p| urgency(p))
}

/// How urgent a pane is, lowest first: its section (Attention, Working, Settled, then none),
/// then its state (blocked, error, working, done, idle, then any other).
fn urgency(pane: &Pane) -> (usize, usize) {
    const SECTIONS: [Section; 3] = [Section::Attention, Section::Working, Section::Settled];
    let section = pane_section(pane);
    let section_rank = SECTIONS
        .iter()
        .position(|s| Some(*s) == section)
        .unwrap_or(SECTIONS.len());
    let state = pane.status.as_ref().map(|s| s.state.as_str());
    let state_rank = URGENCY
        .iter()
        .position(|u| Some(*u) == state)
        .unwrap_or(URGENCY.len());
    (section_rank, state_rank)
}

/// What a task's child agents say under its row: commands have no face there, their panes
/// live on the task's shelf.
#[derive(Debug)]
pub(crate) struct TaskChildren<'a> {
    /// Live child agents, most urgent first, in arrival order on a tie.
    pub agents: Vec<&'a Pane>,
    /// Child agents whose program ended, whatever their exit code, in arrival order: each
    /// keeps its face while its record lives.
    pub done: Vec<&'a Pane>,
    /// The children open in the task's tree, by address.
    pub open: Vec<&'a str>,
}

/// A task's `children` sorted into agents and ended agents.
#[cfg(test)]
pub(crate) fn task_children<'a>(children: &[&'a Pane]) -> TaskChildren<'a> {
    task_children_in(children, &[])
}

/// [`task_children`], the children `open` in the task's tree marked so.
pub(crate) fn task_children_in<'a>(children: &[&'a Pane], open: &[&'a Pane]) -> TaskChildren<'a> {
    let mut out = TaskChildren {
        agents: Vec::new(),
        done: Vec::new(),
        open: open.iter().map(|p| p.address.as_str()).collect(),
    };
    for &child in children.iter().filter(|p| p.agent) {
        if child.finished {
            out.done.push(child);
        } else {
            out.agents.push(child);
        }
    }
    out.agents.sort_by_key(|p| urgency(p));
    out
}

/// What a child is called on its shelf chip and in the crew: the name it was started with,
/// else its agent's provider, else its command's program ([`command_name`]).
pub(crate) fn child_label(pane: &Pane) -> String {
    if let Some(name) = pane.name.as_deref().filter(|n| !n.is_empty()) {
        return name.to_owned();
    }
    if pane.agent {
        return provider_name(pane);
    }
    command_name(pane).to_owned()
}

/// The question before the owner's close stops a child for good: asked while an agent works or
/// waits for them, or while a command still runs. None for an idle agent or a finished child:
/// it closes at once.
pub(crate) fn stop_question(pane: &Pane) -> Option<String> {
    if pane.finished {
        return None;
    }
    let why = if pane.agent {
        match pane.status.as_ref().map(|s| s.state.as_str()) {
            Some("working") => "It is working.",
            Some("blocked") => "It needs you.",
            _ => return None,
        }
    } else {
        "It is still running."
    };
    Some(format!("Stop {}? {why}", sanitize(&child_label(pane))))
}

/// Which agent a child runs: its status's `app`, else the agent program in front or the one
/// it was started with.
pub(crate) fn provider_app(pane: &Pane) -> Option<&str> {
    pane.status
        .as_ref()
        .map(|s| s.app.as_str())
        .filter(|app| !app.is_empty())
        .or_else(|| {
            [pane.program.as_deref(), pane.launched.as_deref()]
                .into_iter()
                .flatten()
                .find(|p| is_agent_program(p))
        })
}

/// The name of the agent a child runs, `Agent` when sh1ft cannot tell.
pub(crate) fn provider_name(pane: &Pane) -> String {
    provider_app(pane).map_or_else(|| "Agent".into(), agent_name)
}

/// The shells a command may be wrapped in (`sh -c "cargo test"`): their name says nothing.
const WRAPPERS: [&str; 5] = ["sh", "bash", "zsh", "fish", "dash"];

/// What a command is called: while it runs, its program in front, else the one it was started
/// with; once finished, the one it was started with first (what was last in front may be a
/// passing helper), unless that is a wrapping shell and a program was seen in front; else its
/// terminal's title; `command` when it has none.
pub(crate) fn command_name(pane: &Pane) -> &str {
    let program = pane.program.as_deref().filter(|p| !p.is_empty());
    let launched = pane.launched.as_deref();
    let wrapped = launched.is_some_and(|l| WRAPPERS.contains(&l)) && program.is_some();
    let names = if pane.finished && !wrapped {
        [launched, program]
    } else {
        [program, launched]
    };
    names
        .into_iter()
        .chain([Some(pane.title.as_str())])
        .flatten()
        .find(|l| !l.is_empty())
        .unwrap_or("command")
}

/// How a row's state reads: its color in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowState {
    Waiting,
    Done,
    Failed,
    Quiet,
}

/// What the sidebar says about a task, read from the workspace alone: no disk, no git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskRow {
    /// The repository folder's name, `No project` without one.
    pub repo: String,
    /// `Waiting <age>`, `New` (an agent waiting for its first prompt), `Done`, `Failed`, else the agent's age; empty for
    /// a shell.
    pub state: String,
    pub state_kind: RowState,
    /// The caps of the key that goes to a task numbered 1 to 9: `⌘` `1`, or `⌃` `A` `1` in the
    /// prefix mode.
    pub key: Option<Vec<String>>,
    pub title: String,
    /// The branch, else the checkout's folder.
    pub place: String,
    /// `MR !<n>` once one is open from the checkout.
    pub fact: Option<String>,
    /// The agent's name, as [`agent_name`] spells it.
    pub agent: Option<String>,
    pub agent_icon: AgentIcon,
    /// What the agent's face is drawn from ([`face_seed`]); empty without an agent.
    pub seed: String,
    /// What the project's color keys on, the same in the sidebar and the top bar: the git folder
    /// every worktree of the repository shares, the folder outside git, the cwd without a
    /// project, else empty. Read from [`Project::repo`], found when the cwd changes: no disk, no
    /// git here.
    pub project_key: String,
}

pub(crate) fn task_row(
    ws: &Workspace,
    tab: &Tab,
    now_ms: u64,
    home: Option<&Path>,
    keymap: &KeymapView,
) -> TaskRow {
    task_row_in(ws, tab, &ws.children_of(tab.id), now_ms, home, keymap)
}

/// [`task_row`] with the task's children already read. The row speaks for the task's own
/// agent ([`own_agent`]); blocked children, shelved or open, only set its state
/// (`1 child waiting`) when no own pane is as urgent, and never its title, face or provider.
pub(crate) fn task_row_in(
    ws: &Workspace,
    tab: &Tab,
    children: &[&Pane],
    now_ms: u64,
    home: Option<&Path>,
    keymap: &KeymapView,
) -> TaskRow {
    let own = own_agent(ws, tab);
    let pane = own.or_else(|| own_terminal(ws, tab));
    let project = pane.and_then(|p| p.project.as_ref());
    let (state, state_kind) = match row_agent(ws, tab, children) {
        Some(p) if ws.is_child(&p.address) => (children_waiting(children), RowState::Waiting),
        Some(p) => row_state(p, now_ms),
        None => (String::new(), RowState::Quiet),
    };
    let status = own.and_then(|p| p.status.as_ref());
    let title = title_of(own, pane);
    let place = project.and_then(|p| p.branch.clone()).unwrap_or_else(|| {
        let folder = project
            .map(|p| p.checkout.as_path())
            .or_else(|| pane.and_then(|p| p.cwd.as_deref()));
        folder_label(folder, home)
    });
    let fact = recorded_mr(ws, tab).map(|iid| format!("MR !{iid}"));
    TaskRow {
        repo: project.map_or_else(|| "No project".into(), |p| repo_name(&p.repo, home)),
        state,
        state_kind,
        key: keymap.task_caps(tab.number),
        title,
        place,
        fact,
        agent: status
            .map(|s| agent_name(&s.app))
            .filter(|name| !name.is_empty()),
        agent_icon: agent_icon(status.map(|s| s.app.as_str())),
        seed: own.map(face_seed).unwrap_or_default().to_owned(),
        project_key: project
            .map(|p| p.repo.as_path())
            .or_else(|| pane.and_then(|p| p.cwd.as_deref()))
            .map(|key| key.display().to_string())
            .unwrap_or_default(),
    }
}

/// The merge request recorded this session for the checkout and branch of the terminal a
/// task's row speaks for, by its number.
pub(crate) fn recorded_mr(ws: &Workspace, tab: &Tab) -> Option<u64> {
    let pane = own_agent(ws, tab).or_else(|| own_terminal(ws, tab))?;
    let project = pane.project.as_ref()?;
    ws.mrs
        .get(&(project.checkout.clone(), project.branch.clone()?))
        .copied()
}

/// A task's title as its row shows it: what its own agent works on, else its terminal's title.
/// A child never renames its task.
pub(crate) fn task_title(ws: &Workspace, tab: &Tab) -> String {
    let agent = own_agent(ws, tab);
    title_of(agent, agent.or_else(|| own_terminal(ws, tab)))
}

/// How many live child agents wait for the user ([`waiting_children`]), as a row's state says
/// it.
fn children_waiting(children: &[&Pane]) -> String {
    match waiting_children(children).count() {
        1 => "1 child waiting".into(),
        n => format!("{n} children waiting"),
    }
}

/// What an agent's face is drawn from: its terminal's name when it has one, else its address.
pub(crate) fn face_seed(pane: &Pane) -> &str {
    pane.name
        .as_deref()
        .filter(|n| !n.is_empty())
        .unwrap_or(&pane.address)
}

fn title_of(agent: Option<&Pane>, pane: Option<&Pane>) -> String {
    agent
        .and_then(|p| p.status.as_ref())
        .map(|s| s.title.clone())
        .filter(|t| !t.is_empty())
        .or_else(|| pane.map(|p| display_title(p, None)))
        .unwrap_or_default()
}

/// The terminal a task's row speaks for without an agent: the focused one; for a focused diff
/// pane, the terminal it follows; else the task's first terminal.
pub(crate) fn focused_terminal<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    ws.pane(&tab.focused)
        .or_else(|| crate::diff::diff_target(&tab.focused).and_then(|t| ws.pane(t)))
        .or_else(|| tab.leaves().into_iter().find_map(|leaf| ws.pane(leaf)))
}

/// A repository's name: its folder's, even at home; [`folder_label`] for a folder without one.
pub(crate) fn repo_name(repo: &Path, home: Option<&Path>) -> String {
    let folder = repo_folder(repo);
    folder.file_name().map_or_else(
        || folder_label(Some(&folder), home),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A pane's state as its row says it: blocked waits, an agent before its first prompt waits for
/// one, an unseen ending shows, else its age.
fn row_state(pane: &Pane, now_ms: u64) -> (String, RowState) {
    let ago = pane
        .since
        .map(|since| age(Duration::from_millis(now_ms.saturating_sub(since))));
    match pane.status.as_ref().map(|s| s.state.as_str()) {
        Some("blocked") => (
            ago.map_or_else(|| "Waiting".into(), |ago| format!("Waiting {ago}")),
            RowState::Waiting,
        ),
        Some("idle") if awaits_first_prompt(pane) => ("New".into(), RowState::Waiting),
        Some("done") if pane.unseen => ("Done".into(), RowState::Done),
        Some("error") if pane.unseen => ("Failed".into(), RowState::Failed),
        _ => (ago.unwrap_or_default(), RowState::Quiet),
    }
}

/// A label from a terminal (a title, a name, a program) as one line: without its control
/// characters, a tab read as a space.
pub(crate) fn clean(label: &str) -> String {
    sanitize(label).replace('\t', " ")
}

/// The most characters a label from a terminal shows before it is cut short.
const LABEL_MAX: usize = 16;

/// A label from a terminal as the sidebar and a pane's bar show it: [`clean`], cut short past
/// [`LABEL_MAX`] characters.
pub(crate) fn short_label(label: &str) -> String {
    let label = clean(label);
    match label.char_indices().nth(LABEL_MAX) {
        Some((cut, _)) => format!("{}…", &label[..cut]),
        None => label,
    }
}

/// An agent's name from its OSC 7501 `app`.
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

/// The icon on the left of a task's row: whose agent works in it, or a shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentIcon {
    Claude,
    Codex,
    Vibe,
    /// An agent sh1ft has no logo for.
    Other,
    /// No agent: a plain terminal.
    Shell,
}

impl AgentIcon {
    /// The icon's asset. Simple Icons ships no OpenAI logo any more: Codex gets Phosphor's
    /// curly brackets.
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Claude => "icons/agents/claude.svg",
            Self::Codex => "icons/brackets-curly.svg",
            Self::Vibe => "icons/agents/mistralai.svg",
            Self::Other => "icons/robot.svg",
            Self::Shell => "icons/terminal-window.svg",
        }
    }

    pub(crate) fn color(self, c: &Chrome) -> Hsla {
        match self {
            Self::Claude => c.warm,
            Self::Codex => c.text,
            Self::Vibe => c.attention,
            Self::Other | Self::Shell => c.muted,
        }
    }
}

/// The icon for an agent's OSC 7501 `app`, through [`agent_name`]; None is a shell.
pub(crate) fn agent_icon(app: Option<&str>) -> AgentIcon {
    let Some(app) = app else {
        return AgentIcon::Shell;
    };
    match agent_name(app).as_str() {
        "Claude Code" => AgentIcon::Claude,
        "Codex" => AgentIcon::Codex,
        "Vibe" => AgentIcon::Vibe,
        _ => AgentIcon::Other,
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

    use crate::layout::Dir;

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
            section(Some(&status("blocked")), false, true),
            Some(Section::Attention)
        );
        assert_eq!(
            section(Some(&status("done")), true, true),
            Some(Section::Attention)
        );
        assert_eq!(
            section(Some(&status("error")), true, true),
            Some(Section::Attention)
        );
    }

    #[test]
    fn seen_or_idle_agents_settle() {
        assert_eq!(
            section(Some(&status("done")), false, true),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("error")), false, true),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("idle")), false, true),
            Some(Section::Settled)
        );
        assert_eq!(
            section(Some(&status("whatever")), false, true),
            Some(Section::Settled)
        );
    }

    #[test]
    fn working_agents_work_and_plain_shells_hide() {
        assert_eq!(
            section(Some(&status("working")), true, true),
            Some(Section::Working)
        );
        assert_eq!(section(None, false, true), None);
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

    /// `address`'s agent runs a turn, then goes idle: it has worked.
    fn work_then_idle(ws: &mut Workspace, address: &str) {
        for state in ["working", "idle"] {
            ws.apply(&CoreEvent::Status {
                terminal: address.into(),
                status: Some(status(state)),
            });
        }
    }

    #[test]
    fn a_new_agent_needs_you_until_its_first_turn() {
        assert_eq!(
            section(Some(&status("idle")), false, false),
            Some(Section::Attention)
        );
        assert_eq!(
            section(Some(&status("working")), false, false),
            Some(Section::Working)
        );
        assert_eq!(
            section(Some(&status("blocked")), false, false),
            Some(Section::Attention)
        );

        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("idle"),
        )]));
        let pane = ws.pane("a").unwrap();
        assert!(!pane.worked);
        assert_eq!(pane_section(pane), Some(Section::Attention));
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
        assert_eq!(row.state, "New");
        assert_eq!(row.state_kind, RowState::Waiting);
        assert_eq!(next_waiting(&ws).as_deref(), Some("a"));
        assert_eq!(waiting_in(&ws, ws.tabs[0].id).as_deref(), Some("a"));

        work_then_idle(&mut ws, "a");
        let pane = ws.pane("a").unwrap();
        assert!(pane.worked);
        assert_eq!(pane_section(pane), Some(Section::Settled));
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
        assert_eq!(row.state_kind, RowState::Quiet);
        assert_ne!(row.state, "New");
        assert_eq!(next_waiting(&ws), None);
        assert_eq!(waiting_in(&ws, ws.tabs[0].id), None);

        // The agent ends: the next one in this terminal is new again.
        ws.apply(&CoreEvent::Status {
            terminal: "a".into(),
            status: None,
        });
        ws.apply(&CoreEvent::Status {
            terminal: "a".into(),
            status: Some(status("idle")),
        });
        assert_eq!(
            pane_section(ws.pane("a").unwrap()),
            Some(Section::Attention)
        );
    }

    #[test]
    fn an_unseen_ending_needs_you_whether_or_not_it_worked() {
        for worked in [false, true] {
            assert_eq!(
                section(Some(&status("done")), true, worked),
                Some(Section::Attention)
            );
            assert_eq!(
                section(Some(&status("error")), true, worked),
                Some(Section::Attention)
            );
        }
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, None),
            terminal("b", None, None),
        ]));
        ws.focus("a");
        ws.apply(&CoreEvent::Status {
            terminal: "b".into(),
            status: Some(status("done")),
        });
        let b = ws.pane("b").unwrap();
        assert!(b.unseen && b.worked, "{b:?}");
        assert_eq!(pane_section(b), Some(Section::Attention));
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
    fn a_task_row_names_the_pane_that_waits() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None, Some("working")),
            terminal("b", None, Some("idle")),
        ]));
        ws.focus("a");
        ws.split_focused(Dir::Row, "c");
        ws.apply(&CoreEvent::Created(terminal("c", None, Some("blocked"))));
        let (one, two) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(waiting_in(&ws, one).as_deref(), Some("c"));
        assert_eq!(
            waiting_in(&ws, two).as_deref(),
            Some("b"),
            "a new agent waits for its first prompt"
        );
        work_then_idle(&mut ws, "b");
        assert_eq!(
            waiting_in(&ws, two),
            None,
            "idle once worked waits for nobody"
        );
        assert_eq!(waiting_in(&ws, 999), None);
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
        work_then_idle(&mut ws, "c");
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

    /// `address`, started from `parent`, its agent in `state`.
    fn child(address: &str, parent: &str, state: Option<&str>) -> TerminalInfo {
        TerminalInfo {
            parent: Some(parent.into()),
            die_with_parent: true,
            ..terminal(address, None, state)
        }
    }

    fn running(program: &str) -> Option<sh1ft_hc::Foreground> {
        Some(sh1ft_hc::Foreground {
            pid: 2,
            name: program.into(),
            ..sh1ft_hc::Foreground::default()
        })
    }

    fn addresses(panes: &[&Pane]) -> Vec<String> {
        panes.iter().map(|p| p.address.clone()).collect()
    }

    #[test]
    fn a_child_starting_claude_is_an_agent_before_its_first_status() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("claude"),
            ..child("b", "a", None)
        }));
        assert!(ws.pane("b").unwrap().agent);
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert_eq!(addresses(&children.agents), ["b"]);
        assert!(children.done.is_empty());
    }

    #[test]
    fn an_agent_stays_an_agent_after_its_program_changes() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("codex"),
            ..child("b", "a", None)
        }));
        ws.apply(&CoreEvent::Created(child("c", "a", None)));
        assert!(!ws.pane("c").unwrap().agent, "a plain command");
        for foreground in [running("zsh"), None] {
            ws.apply(&CoreEvent::Foreground {
                terminal: "b".into(),
                foreground,
            });
        }
        // `c` reports a status once, then clears it.
        for status in [Some(status("working")), None] {
            ws.apply(&CoreEvent::Status {
                terminal: "c".into(),
                status,
            });
        }
        assert!(ws.pane("b").unwrap().agent);
        assert!(ws.pane("c").unwrap().agent);
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert_eq!(addresses(&children.agents), ["b", "c"]);
    }

    #[test]
    fn a_waiting_child_puts_its_task_in_needs_you() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        ws.apply(&CoreEvent::Created(child("b", "a", Some("working"))));
        let id = ws.tabs[0].id;
        assert_eq!(sorted(&ws), [vec![], vec![], vec![id], vec![]]);
        ws.apply(&CoreEvent::Status {
            terminal: "b".into(),
            status: Some(status("blocked")),
        });
        assert_eq!(sorted(&ws), [vec![id], vec![], vec![], vec![]]);
        assert_eq!(waiting_in(&ws, id).as_deref(), Some("b"));
        ws.focus("a");
        assert_eq!(next_waiting(&ws).as_deref(), Some("b"));
    }

    #[test]
    fn a_failed_command_leaves_the_task_where_it_was() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        for (address, program) in [("b", "cargo"), ("c", "pnpm")] {
            ws.apply(&CoreEvent::Created(TerminalInfo {
                foreground: running(program),
                ..child(address, "a", None)
            }));
        }
        ws.apply(&CoreEvent::Created(TerminalInfo {
            title: "build".into(),
            ..child("d", "a", None)
        }));
        let id = ws.tabs[0].id;
        for (address, exit_code) in [("b", Some(1)), ("c", Some(0))] {
            ws.apply(&CoreEvent::Finished {
                terminal: address.into(),
                exit_code,
            });
        }
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert!(children.agents.is_empty(), "commands have no face");
        assert!(children.done.is_empty());
        assert_eq!(ws.tabs[0].shelf.len(), 2, "the failure and the live one");
        assert_eq!(sorted(&ws), [vec![], vec![], vec![id], vec![]]);
        assert_eq!(waiting_in(&ws, id), None);
        assert_eq!(own_agent(&ws, &ws.tabs[0]).unwrap().address, "a");
    }

    #[test]
    fn child_agents_are_listed_most_urgent_first() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        for (address, state) in [("b", "working"), ("c", "blocked"), ("d", "idle")] {
            ws.apply(&CoreEvent::Created(child(address, "a", Some(state))));
        }
        work_then_idle(&mut ws, "d");
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert_eq!(addresses(&children.agents), ["c", "b", "d"]);
    }

    #[test]
    fn finished_child_agents_are_kept_apart() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        for (address, exit_code) in [("b", Some(0)), ("c", Some(1))] {
            ws.apply(&CoreEvent::Created(child(address, "a", Some("blocked"))));
            ws.apply(&CoreEvent::Finished {
                terminal: address.into(),
                exit_code,
            });
        }
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert_eq!(addresses(&children.done), ["b", "c"]);
        assert!(children.agents.is_empty());
        let id = ws.tabs[0].id;
        assert_eq!(
            sorted(&ws),
            [vec![], vec![id], vec![], vec![]],
            "a finished child never moves its task"
        );
        assert_eq!(waiting_in(&ws, id), None);
        assert_eq!(next_waiting(&ws), None);
    }

    #[test]
    fn an_opened_child_stays_in_the_crew_marked_open() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        ws.apply(&CoreEvent::Created(child("b", "a", Some("blocked"))));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("cargo"),
            ..child("c", "a", None)
        }));
        let tab = &ws.tabs[0];
        assert!(ws.open_children(tab).is_empty(), "on the shelf, not open");
        assert_eq!(
            task_children_in(&ws.children_of(tab.id), &[]).open,
            Vec::<&str>::new()
        );
        ws.focus("b");
        ws.focus("c");
        let tab = &ws.tabs[0];
        assert_eq!(tab.visible(), ["a", "c", "b"], "each right of its parent");
        assert_eq!(addresses(&ws.children_of(tab.id)), ["b", "c"]);
        let open = ws.open_children(tab);
        assert_eq!(addresses(&open), ["b", "c"], "in arrival order");
        let children = task_children_in(&ws.children_of(tab.id), &open);
        assert_eq!(addresses(&children.agents), ["b"]);
        assert_eq!(children.open, ["b", "c"]);
        assert_eq!(waiting_in(&ws, tab.id).as_deref(), Some("b"), "as a pane");
        assert_eq!(
            own_agent(&ws, tab),
            None,
            "a child never speaks for its task"
        );
        assert!(
            ws.open_children(&ws.tabs[0])
                .iter()
                .all(|p| p.address != "a")
        );
    }

    #[test]
    fn a_fresh_idle_child_does_not_need_you() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        ws.apply(&CoreEvent::Created(child("b", "a", Some("idle"))));
        assert_eq!(
            pane_section(ws.pane("b").unwrap()),
            Some(Section::Attention)
        );
        let id = ws.tabs[0].id;
        assert_eq!(sorted(&ws), [vec![], vec![], vec![id], vec![]]);
        assert_eq!(waiting_in(&ws, id), None);
        ws.focus("a");
        assert_eq!(next_waiting(&ws), None);
        assert_eq!(
            addresses(&task_children(&ws.children_of(ws.tabs[0].id)).agents),
            ["b"]
        );
    }

    #[test]
    fn a_done_child_does_not_need_you() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("working"),
        )]));
        ws.focus("a");
        for (address, state) in [("b", "done"), ("c", "error")] {
            ws.apply(&CoreEvent::Created(child(address, "a", Some("working"))));
            ws.apply(&CoreEvent::Status {
                terminal: address.into(),
                status: Some(status(state)),
            });
            let pane = ws.pane(address).unwrap();
            assert!(pane.unseen, "{pane:?}");
        }
        let id = ws.tabs[0].id;
        assert_eq!(sorted(&ws), [vec![], vec![], vec![id], vec![]]);
        assert_eq!(waiting_in(&ws, id), None);
        assert_eq!(next_waiting(&ws), None);
    }

    #[test]
    fn blocked_children_keep_their_order_behind_the_task_panes() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal(
            "a",
            None,
            Some("blocked"),
        )]));
        for address in ["b", "c"] {
            ws.apply(&CoreEvent::Created(child(address, "a", Some("blocked"))));
        }
        let id = ws.tabs[0].id;
        assert_eq!(
            addresses(&task_children(&ws.children_of(ws.tabs[0].id)).agents),
            ["b", "c"]
        );
        assert_eq!(waiting_in(&ws, id).as_deref(), Some("a"), "the pane first");
        ws.apply(&CoreEvent::Status {
            terminal: "a".into(),
            status: Some(status("working")),
        });
        assert_eq!(waiting_in(&ws, id).as_deref(), Some("b"));
    }

    #[test]
    fn a_child_is_named_by_its_name_its_agent_or_its_program() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            name: Some("tests".into()),
            foreground: running("cargo"),
            ..child("b", "a", None)
        }));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("claude"),
            ..child("c", "a", None)
        }));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("pnpm"),
            ..child("d", "a", None)
        }));
        let labels: Vec<String> = ["b", "c", "d"]
            .iter()
            .map(|a| child_label(ws.pane(a).unwrap()))
            .collect();
        assert_eq!(labels, ["tests", "Claude Code", "pnpm"]);
    }

    #[test]
    fn closing_a_child_asks_only_while_it_works_or_waits() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        for (address, state) in [("b", "working"), ("c", "blocked"), ("d", "idle")] {
            ws.apply(&CoreEvent::Created(TerminalInfo {
                name: Some(format!("agent-{address}")),
                ..child(address, "a", Some(state))
            }));
        }
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("cargo"),
            ..child("e", "a", None)
        }));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            foreground: running("pnpm"),
            ..child("f", "a", None)
        }));
        ws.apply(&CoreEvent::Finished {
            terminal: "f".into(),
            exit_code: Some(1),
        });
        let questions: Vec<Option<String>> = ["b", "c", "d", "e", "f"]
            .iter()
            .map(|a| stop_question(ws.pane(a).unwrap()))
            .collect();
        assert_eq!(
            questions,
            [
                Some("Stop agent-b? It is working.".to_owned()),
                Some("Stop agent-c? It needs you.".to_owned()),
                None,
                Some("Stop cargo? It is still running.".to_owned()),
                None,
            ]
        );
    }

    #[test]
    fn a_command_is_named_by_its_program() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            argv: vec!["/usr/bin/make".into(), "test".into()],
            ..child("b", "a", None)
        }));
        ws.apply(&CoreEvent::Finished {
            terminal: "b".into(),
            exit_code: Some(0),
        });
        ws.apply(&CoreEvent::Created(TerminalInfo {
            argv: vec!["sh".into(), "-c".into(), "cargo test".into()],
            foreground: running("cargo"),
            ..child("c", "a", None)
        }));
        ws.apply(&CoreEvent::Created(child("d", "a", None)));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            argv: vec!["/bin/bash".into(), "-c".into(), "cargo test".into()],
            foreground: running("cargo"),
            ..child("e", "a", None)
        }));
        ws.apply(&CoreEvent::Finished {
            terminal: "e".into(),
            exit_code: Some(0),
        });
        let labels: Vec<&str> = ["b", "c", "d", "e"]
            .iter()
            .map(|a| command_name(ws.pane(a).unwrap()))
            .collect();
        assert_eq!(
            labels,
            ["make", "cargo", "command", "cargo"],
            "never an address, never the shell that wrapped it"
        );
    }

    #[test]
    fn a_shelved_child_never_counts_as_one_of_its_task_agents() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        ws.apply(&CoreEvent::Created(child("b", "a", Some("idle"))));
        ws.apply(&CoreEvent::Created(child("c", "a", Some("working"))));
        let tab = &ws.tabs[0];
        assert_eq!(tab.leaves(), ["a", "b", "c"]);
        assert_eq!(own_agent(&ws, tab), None, "the task is a shell");
        let id = tab.id;
        assert_eq!(sorted(&ws), [vec![], vec![], vec![id], vec![]]);
        let names: Vec<(Section, Vec<String>)> = agent_sections(&ws)
            .iter()
            .map(|(s, panes)| (*s, addresses(panes)))
            .collect();
        assert_eq!(
            names,
            [
                (Section::Attention, vec![]),
                (Section::Working, vec!["c".to_owned()]),
                (Section::Settled, vec![]),
            ],
            "a fresh idle child does not need you"
        );
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
        assert_eq!(row.fact, None, "no pane count");
    }

    /// The workspace's tabs, merged into the first one: `a` stays, the others join it.
    fn one_task(ws: &mut Workspace, others: &[&str]) {
        let to = ws.tabs[0].id;
        for leaf in others {
            assert!(ws.move_leaf(leaf, to), "{leaf} joins");
        }
    }

    fn keys() -> KeymapView {
        KeymapView::from_config(&sh1ft_config::Config::default())
    }

    fn caps(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| (*p).to_owned()).collect()
    }

    /// The row's caps are the task's binding in the keyboard mode in force.
    #[test]
    fn a_row_shows_its_task_binding_as_caps() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        let prefix = KeymapView::from_config(&sh1ft_config::Config {
            keymap: sh1ft_config::KeymapMode::Prefix,
            ..sh1ft_config::Config::default()
        });
        assert_eq!(
            task_row(&ws, &ws.tabs[0], 0, None, &prefix).key,
            Some(caps(&["⌃", "A", "1"]))
        );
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
        work_then_idle(&mut ws, "b");
        let (first, second) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(sorted(&ws), [vec![], vec![first], vec![], vec![second]]);
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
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
        let row = task_row(&ws, &ws.tabs[0], now, None, &keys());
        assert_eq!(row.state, "Waiting 4m");
        assert_eq!(row.state_kind, RowState::Waiting);
        assert_eq!(row.key, Some(caps(&["⌘", "2"])));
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
            let row = task_row(&ws, &ws.tabs[1], now, None, &keys());
            assert_eq!((row.state.as_str(), row.state_kind), (label, kind));
        }
        ws.panes[1].since = Some(now - 2 * 3_600_000);
        ws.panes[1].unseen = false;
        let row = task_row(&ws, &ws.tabs[1], now, None, &keys());
        assert_eq!(
            (row.state.as_str(), row.state_kind),
            ("2h", RowState::Quiet)
        );
    }

    #[test]
    fn a_row_never_counts_its_panes() {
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
        assert_eq!(task_row(&ws, &ws.tabs[0], 0, None, &keys()).fact, None);
        let mut alone = Workspace::default();
        alone.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        assert_eq!(
            task_row(&alone, &alone.tabs[0], 0, None, &keys()).fact,
            None
        );
    }

    fn with_project(ws: &mut Workspace, address: &str, project: Project) {
        let pane = ws.panes.iter_mut().find(|p| p.address == address).unwrap();
        pane.project = Some(project);
    }

    #[test]
    fn a_row_states_its_merge_request() {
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
        assert_eq!(task_row(&ws, &ws.tabs[0], 0, None, &keys()).fact, None);
        ws.mrs
            .insert(("/w/vaulnaire-feat".into(), "feat/rooms".into()), 14);
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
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
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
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
        let row = task_row(&ws, &ws.tabs[0], 0, Some(Path::new("/Users/me")), &keys());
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
            task_row(&ws, &ws.tabs[0], 0, None, &keys()).fact.as_deref(),
            Some("MR !14")
        );
        with_project(&mut ws, "a", on("fix/spa"));
        assert_eq!(task_row(&ws, &ws.tabs[0], 0, None, &keys()).fact, None);
    }

    #[test]
    fn a_row_without_a_project_says_so() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
        assert_eq!(row.repo, "No project");
        assert_eq!(row.place, folder_label(None, None));
        assert_eq!(row.key, Some(caps(&["⌘", "1"])), "numbered on arrival");
        for number in [0, 10] {
            ws.tabs[0].number = number;
            assert_eq!(
                task_row(&ws, &ws.tabs[0], 0, None, &keys()).key,
                None,
                "{number}"
            );
        }
    }

    #[test]
    fn a_task_focused_on_its_diff_speaks_for_its_terminal() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None, None)]));
        let checkout = PathBuf::from("/x/proj");
        with_project(
            &mut ws,
            "a",
            Project {
                checkout: checkout.clone(),
                repo: checkout.join(".git"),
                branch: Some("feat".into()),
            },
        );
        assert_eq!(ws.open_diff("a"), Some(true));
        assert_eq!(
            ws.tabs[0].focused,
            crate::diff::diff_leaf("a"),
            "the diff has the focus"
        );
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys());
        assert_eq!(row.repo, "proj");
        assert_eq!(row.title, "a");
        assert_eq!(row.place, "feat");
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
    fn agents_get_their_icons() {
        assert_eq!(agent_icon(Some("claude-code")), AgentIcon::Claude);
        assert_eq!(agent_icon(Some("codex")), AgentIcon::Codex);
        assert_eq!(agent_icon(Some("vibe")), AgentIcon::Vibe);
        assert_eq!(agent_icon(Some("mistral-vibe")), AgentIcon::Vibe);
        assert_eq!(agent_icon(Some("aider")), AgentIcon::Other);
        assert_eq!(
            agent_icon(Some("")),
            AgentIcon::Other,
            "an agent all the same"
        );
        assert_eq!(agent_icon(None), AgentIcon::Shell);
    }

    #[test]
    fn every_agent_icon_is_a_built_in_asset() {
        use gpui::AssetSource;
        for icon in [
            AgentIcon::Claude,
            AgentIcon::Codex,
            AgentIcon::Vibe,
            AgentIcon::Other,
            AgentIcon::Shell,
        ] {
            assert!(
                crate::assets::Assets.load(icon.path()).unwrap().is_some(),
                "{icon:?}"
            );
        }
    }

    #[test]
    fn a_row_carries_its_agents_icon() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                status: Some(Status {
                    state: "working".into(),
                    app: "codex".into(),
                    ..Status::default()
                }),
                ..terminal("a", None, None)
            },
            terminal("b", None, None),
        ]));
        let row = |i: usize| task_row(&ws, &ws.tabs[i], 0, None, &keys()).agent_icon;
        assert_eq!(row(0), AgentIcon::Codex);
        assert_eq!(row(1), AgentIcon::Shell);
    }

    /// Runs git in `dir`, away from the owner's config and any repository the tests run in.
    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Hôtel Brumelonde",
                "-c",
                "user.email=brumelonde@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn two_worktrees_of_one_repo_share_a_project_color() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("brumelonde-api");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("rooms.txt"), "Chambre 11\n").unwrap();
        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-q", "-m", "list the rooms"]);
        let tree = dir.path().join("brumelonde-api-spa");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/spa",
                tree.to_str().unwrap(),
            ],
        );
        let other = dir.path().join("marnegrise-site");
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q", "-b", "main"]);

        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", Some(&main), None),
            terminal("b", Some(&tree), None),
            terminal("c", Some(&other), None),
            terminal("d", None, None),
        ]));
        let key = |i: usize| task_row(&ws, &ws.tabs[i], 0, None, &keys()).project_key;
        assert_eq!(key(0), key(1), "two worktrees, one project");
        assert_ne!(key(0), key(2), "another repository");
        // The key is the repository's shared git folder, as git itself names it.
        let common = sh1ft_git::common_dir(&tree).unwrap();
        assert_eq!(key(1), common.display().to_string());
        // Outside git, the folder; with no folder at all, still a key.
        let plain = dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let mut outside = Workspace::default();
        outside.apply(&CoreEvent::Snapshot(vec![terminal(
            "p",
            Some(&plain),
            None,
        )]));
        assert_eq!(
            task_row(&outside, &outside.tabs[0], 0, None, &keys()).project_key,
            plain.display().to_string()
        );
        assert_eq!(key(3), "");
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
