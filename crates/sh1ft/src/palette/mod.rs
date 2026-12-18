//! The palette as a launcher: it searches the open tasks, their panes, the local branches of
//! their repositories, the merge requests found for them and the commands, grouped, and always
//! offers to start a task from the query. `Tab` on a task scopes the list to that task's actions.
//! In its `Add` mode, what `+ Add` puts in the task. How it draws lives in [`view`].

pub mod sources;
mod view;

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use sh1ft_config::{BindAction, Problem, ThemeChoice};

pub(crate) use view::{Around, overlay};

use crate::appearance::AppearanceMode;
use crate::diff::diff_target;
use crate::fuzzy;
use crate::keymap::{Command, command};
use crate::panebar::bar_text;
use crate::sections::{
    agent_pane, focused_terminal, own_agent, own_terminal, recorded_mr, repo_name, task_sections,
    task_title,
};
use crate::tab::Tab;
use crate::window::{RestorePane, StopChild};
use crate::workspace::{Pane, Workspace, now_ms};

/// One line of the palette.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Action {
        name: &'static str,
        label: String,
        run: Command,
    },
    /// An open task.
    Tab {
        id: u64,
        title: String,
        /// Its project's folder name.
        folder: Option<String>,
        /// Its repository's name, the one its row shows: a worktree's differs from its folder.
        repo: Option<String>,
        /// The branch its checkout is on.
        branch: Option<String>,
    },
    OpenConfig,
    /// The config's problems, when there are some.
    Problems(usize),
    /// Asks for a GitLab host and its token, kept in the Keychain.
    AddGitLabToken,
    /// Picks a side of the theme pair; `active` is the mode in force.
    Appearance {
        mode: AppearanceMode,
        active: bool,
    },
    /// `+ Add`: the diff of the task's agent (else its terminal), beside it.
    AddDiff {
        terminal: String,
    },
    /// `+ Add`: nvim in the focused pane's folder, right of it.
    AddNvim,
    /// `+ Add`: a shell right of the focused pane.
    AddShell,
    /// `+ Add`: another task's pane, moved into task `to`.
    MovePane {
        leaf: String,
        to: u64,
        /// The pane's bar title.
        title: String,
        /// Its task's title.
        task: String,
    },
    /// A pane of an open task, by its bar title.
    Pane {
        leaf: String,
        title: String,
        /// Its task's title.
        task: String,
    },
    /// A local branch of the git root `root` of an open task; `task` is the open task already
    /// on it, if any.
    Branch {
        root: PathBuf,
        name: String,
        project: String,
        task: Option<u64>,
    },
    /// The merge request the forge found for an open task's branch.
    MergeRequest {
        url: String,
        title: String,
        /// `host/path`, as the forge names it.
        project: String,
        /// The forge's host: the only one its URL may open on.
        host: String,
    },
    /// One of a task's actions, listed once the palette is scoped to it.
    TaskAction {
        task: u64,
        action: TaskAction,
    },
    /// The last row: a new task in `cwd` from the query, run by `agent` (a shell without one).
    StartTask {
        query: String,
        cwd: PathBuf,
        project: String,
        agent: Option<Agent>,
    },
}

/// What a scoped palette offers for its task, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskAction {
    ReviewDiff,
    /// Only when a merge request is recorded for the task's terminal.
    OpenMr,
    ReplyToAgent,
    Shelve,
    Close,
}

impl TaskAction {
    pub fn label(self) -> &'static str {
        match self {
            TaskAction::ReviewDiff => "Review the diff",
            TaskAction::OpenMr => "Open the merge request",
            TaskAction::ReplyToAgent => "Reply to the agent",
            TaskAction::Shelve => "Shelve the task",
            TaskAction::Close => "Close the task",
        }
    }
}

/// The groups of the launcher, in the order they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Tasks,
    Panes,
    Branches,
    MergeRequests,
    Commands,
    /// A scoped task's actions.
    Actions,
    /// The "Start a task" row.
    StartNew,
    /// `+ Add`: a new pane (diff, nvim, shell).
    NewPane,
    /// `+ Add`: a pane moved in from another task.
    OtherTasks,
}

impl Entry {
    /// What the query is matched against.
    pub fn text(&self) -> String {
        match self {
            Entry::Action { label, .. } => label.clone(),
            Entry::Tab {
                title,
                folder,
                repo,
                branch,
                ..
            } => [Some(title), folder.as_ref(), repo.as_ref(), branch.as_ref()]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" "),
            Entry::OpenConfig => "Open config file".into(),
            Entry::AddGitLabToken => "Add GitLab token".into(),
            Entry::Appearance { mode, .. } => mode.label().into(),
            Entry::Problems(n) => format!("Show config problems ({n})"),
            Entry::AddDiff { .. } => "Diff".into(),
            Entry::AddNvim => "nvim".into(),
            Entry::AddShell => "Shell".into(),
            Entry::MovePane { title, task, .. } => format!("{title}  {task}"),
            Entry::Pane { title, task, .. } => format!("{title} {task}"),
            Entry::Branch { name, project, .. } => format!("{name} {project}"),
            Entry::MergeRequest { title, project, .. } => format!("{title} {project}"),
            Entry::TaskAction { action, .. } => action.label().into(),
            Entry::StartTask { query, .. } => query.clone(),
        }
    }

    /// The group the entry is listed in; everything not named is a command.
    pub fn group(&self) -> Group {
        match self {
            Entry::Tab { .. } => Group::Tasks,
            Entry::Pane { .. } => Group::Panes,
            Entry::Branch { .. } => Group::Branches,
            Entry::MergeRequest { .. } => Group::MergeRequests,
            Entry::TaskAction { .. } => Group::Actions,
            Entry::StartTask { .. } => Group::StartNew,
            _ => Group::Commands,
        }
    }
}

/// An agent the launcher can start a task with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    pub command: &'static str,
    pub name: &'static str,
}

/// The agents the launcher knows, in the order their chips show. Fixed in this lot.
pub const AGENTS: [Agent; 3] = [
    Agent {
        command: "claude",
        name: "Claude Code",
    },
    Agent {
        command: "codex",
        name: "Codex",
    },
    Agent {
        command: "vibe",
        name: "Vibe",
    },
];

/// Where the start row creates its task, and the project name it shows: the focused task's
/// focused terminal (else its agent pane) folder, named after its git root, else after itself;
/// `home` without one.
pub fn start_place(ws: &Workspace, home: &Path) -> (PathBuf, String) {
    let pane = ws
        .selected_tab()
        .and_then(|tab| focused_terminal(ws, tab).or_else(|| agent_pane(ws, tab)));
    let Some(cwd) = pane.and_then(|p| p.cwd.clone()) else {
        return (home.to_path_buf(), folder_name(home));
    };
    let root = pane
        .and_then(|p| p.project.as_ref())
        .map_or(cwd.as_path(), |p| p.checkout.as_path());
    let project = folder_name(root);
    (cwd, project)
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The actions the palette offers, by binding name, with their label.
pub(crate) const ACTIONS: [(&str, &str); 34] = [
    ("new_tab", "New task"),
    ("show_diff", "Show diff"),
    ("split_right", "Split right"),
    ("split_down", "Split down"),
    ("close_pane", "Close pane"),
    ("close_tab", "Close task"),
    ("zoom", "Fill pane"),
    ("add_pane", "Add pane"),
    ("minimize_pane", "Minimize pane"),
    ("focus_left", "Focus pane left"),
    ("focus_right", "Focus pane right"),
    ("focus_up", "Focus pane up"),
    ("focus_down", "Focus pane down"),
    ("resize_left", "Resize pane left"),
    ("resize_right", "Resize pane right"),
    ("resize_up", "Resize pane up"),
    ("resize_down", "Resize pane down"),
    ("move_pane_left", "Move pane left"),
    ("move_pane_right", "Move pane right"),
    ("move_pane_up", "Move pane up"),
    ("move_pane_down", "Move pane down"),
    ("next_tab", "Next task"),
    ("prev_tab", "Previous task"),
    ("search", "Find"),
    ("copy_mode", "Copy mode"),
    ("copy", "Copy"),
    ("paste", "Paste"),
    ("reload_config", "Reload config"),
    ("open_keymap", "Open keymap file"),
    ("settings", "Settings"),
    ("quit", "Quit sh1ft"),
    ("next_waiting", "Go to next waiting agent"),
    ("keep_awake", "Keep awake: cycle mode"),
    ("toggle_sidebar", "Toggle sidebar"),
];

/// Everything the palette lists from the workspace and the config: the open tasks in sidebar
/// order with their actions, every pane of every task, then the commands: actions, the stop of a focused child, the appearance modes (only for a
/// light/dark pair, the only theme they pick a side of), the shelf's chips to restore, then the
/// config.
pub fn entries(workspace: &Workspace, problems: usize, theme: &ThemeChoice) -> Vec<Entry> {
    let actions = ACTIONS.iter().filter_map(|&(name, label)| {
        let run = command(&BindAction::Action(name.into(), None))?;
        Some(Entry::Action {
            name,
            label: label.into(),
            run,
        })
    });
    let now = now_ms();
    let restores = workspace
        .shelf_chips()
        .into_iter()
        .enumerate()
        .map(|(i, leaf)| {
            let run = Command::Action(Box::new(RestorePane(i)));
            Entry::Action {
                name: "restore_pane",
                label: format!("Restore pane: {}", bar_text(workspace, &leaf, now).title),
                run,
            }
        })
        .collect::<Vec<_>>();
    let ordered: Vec<&Tab> = task_sections(workspace)
        .ordered()
        .filter_map(|id| workspace.tabs.iter().find(|t| t.id == id))
        .collect();
    let tasks = ordered
        .iter()
        .flat_map(|tab| task_entries(workspace, tab))
        .collect::<Vec<_>>();
    let panes = ordered
        .iter()
        .flat_map(|tab| pane_entries(workspace, tab, now))
        .collect::<Vec<_>>();
    let appearance = match theme {
        ThemeChoice::LightDark { .. } => AppearanceMode::ALL
            .iter()
            .map(|&mode| Entry::Appearance {
                mode,
                active: mode == workspace.appearance,
            })
            .collect(),
        ThemeChoice::Single(_) => Vec::new(),
    };
    let problems = (problems > 0).then_some(Entry::Problems(problems));
    tasks
        .into_iter()
        .chain(panes)
        .chain(actions)
        .chain(stop_child(workspace))
        .chain(appearance)
        .chain(restores)
        .chain([Entry::OpenConfig, Entry::AddGitLabToken])
        .chain(problems)
        .collect()
}

/// `Stop child terminal` while the focused pane is a child: `cmd-w` only hides its pane.
fn stop_child(ws: &Workspace) -> Option<Entry> {
    let address = ws.focused_address().filter(|a| ws.is_child(a))?;
    Some(Entry::Action {
        name: "stop_child",
        label: "Stop child terminal".into(),
        run: Command::Action(Box::new(StopChild(address.to_owned()))),
    })
}

/// A task's row, then its actions: Open the merge request only when one is recorded for the
/// terminal its row speaks for, so the scoped list never changes under the user; Reply to the
/// agent only when the task has one; Shelve only with more than one pane in view. The row's
/// repo and branch come from the same terminal as its title and merge request, the task's own
/// (a child opened in it never lends them); its folder is that project's, else the folder of
/// the task's own focused terminal.
fn task_entries(ws: &Workspace, tab: &Tab) -> Vec<Entry> {
    let pane = own_agent(ws, tab).or_else(|| own_terminal(ws, tab));
    let project = pane.and_then(|p| p.project.as_ref());
    let folder = project
        .map(|p| p.checkout.as_path())
        .or_else(|| own_terminal(ws, tab).and_then(|p| p.cwd.as_deref()))
        .map(folder_name);
    let row = Entry::Tab {
        id: tab.id,
        title: task_title(ws, tab),
        folder,
        repo: project.map(|p| repo_name(&p.repo, None)),
        branch: project.and_then(|p| p.branch.clone()),
    };
    let has_mr = recorded_mr(ws, tab).is_some();
    // A shell task has no agent to reply to.
    let has_agent = agent_pane(ws, tab).is_some();
    // Shelving minimizes the focused pane, which the last pane in view never is.
    let can_shelve = tab.visible().len() > 1;
    let actions = [
        TaskAction::ReviewDiff,
        TaskAction::OpenMr,
        TaskAction::ReplyToAgent,
        TaskAction::Shelve,
        TaskAction::Close,
    ]
    .into_iter()
    .filter(|a| has_mr || *a != TaskAction::OpenMr)
    .filter(|a| can_shelve || *a != TaskAction::Shelve)
    .filter(|a| has_agent || *a != TaskAction::ReplyToAgent)
    .map(|action| Entry::TaskAction {
        task: tab.id,
        action,
    });
    std::iter::once(row).chain(actions).collect()
}

/// Each pane of a task, terminals and diff panes, in the tree then on the shelf, by its bar
/// title.
fn pane_entries(ws: &Workspace, tab: &Tab, now_ms: u64) -> Vec<Entry> {
    let task = task_title(ws, tab);
    tab.leaves()
        .into_iter()
        .map(|leaf| Entry::Pane {
            leaf: leaf.to_owned(),
            title: bar_text(ws, leaf, now_ms).title,
            task: task.clone(),
        })
        .collect()
}

/// What `+ Add` offers, in order: the diff of the selected task's agent (none without a
/// terminal), nvim, a shell, then each pane of every other task. Read from the workspace alone.
pub fn add_entries(ws: &Workspace, now_ms: u64) -> Vec<Entry> {
    let tab = ws.selected_tab();
    let diff = tab
        .and_then(|t| visible_terminal(ws, t))
        .map(|p| Entry::AddDiff {
            terminal: p.address.clone(),
        });
    let moves = tab.map_or_else(Vec::new, |here| {
        ws.tabs
            .iter()
            .filter(|other| other.id != here.id)
            .flat_map(|other| {
                let task = task_title(ws, other);
                // A diff pane moves with its terminal, never alone.
                let terminals = other
                    .leaves()
                    .into_iter()
                    .filter(|l| diff_target(l).is_none());
                terminals.map(move |leaf| Entry::MovePane {
                    leaf: leaf.to_owned(),
                    to: here.id,
                    title: bar_text(ws, leaf, now_ms).title,
                    task: task.clone(),
                })
            })
            .collect()
    });
    diff.into_iter()
        .chain([Entry::AddNvim, Entry::AddShell])
        .chain(moves)
        .collect()
}

/// The terminal whose diff `+ Add` offers, among those in view with a folder (a diff needs
/// one): the task's agent, else the focused terminal ([`Workspace::tab_pane`]'s order), else the
/// first one in view.
fn visible_terminal<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    let visible = tab.visible();
    let usable = |p: &&Pane| visible.contains(&p.address.as_str()) && p.cwd.is_some();
    agent_pane(ws, tab)
        .filter(usable)
        .or_else(|| ws.tab_pane(tab).filter(usable))
        .or_else(|| {
            visible
                .iter()
                .filter_map(|leaf| ws.pane(leaf))
                .find(|p| p.cwd.is_some())
        })
}

/// What the command list is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The launcher: tasks, panes, branches, merge requests, commands, and the start row.
    Commands,
    /// `+ Add`: a pane to put in the selected task.
    Add,
}

/// Each group shows at most this many results for a typed query...
const PER_GROUP: usize = 5;
/// ...and this many in all, before the start row.
const TOTAL: usize = 7;
/// The most branches kept: [`Palette::groups`] runs on every render and scans them all.
pub const MAX_BRANCHES: usize = 500;

/// An entry with what the query is matched against, worked out once when it comes in: the
/// list is filtered on every render.
struct Item {
    entry: Entry,
    /// [`Entry::text`], for the fuzzy commands.
    text: String,
    /// The text lowercased, for the terms.
    search: String,
}

impl Item {
    fn new(entry: Entry) -> Item {
        let text = entry.text();
        let search = text.to_lowercase();
        Item {
            entry,
            text,
            search,
        }
    }

    fn matches(&self, terms: &[&str]) -> bool {
        terms.iter().all(|t| self.search.contains(t))
    }
}

pub struct Palette {
    /// Changed through [`Palette::type_text`] and [`Palette::backspace`] only: the start row
    /// carries it.
    pub query: String,
    pub selected: usize,
    pub mode: Mode,
    /// The agent the start row runs, among [`Palette::agents`].
    pub agent: usize,
    /// The task whose actions are listed, after `Tab` on its row.
    scope: Option<u64>,
    tasks: Vec<Item>,
    panes: Vec<Item>,
    branches: Vec<Item>,
    merge_requests: Vec<Item>,
    commands: Vec<Item>,
    actions: Vec<Item>,
    agents: Vec<Agent>,
    /// The session's choice of agent, by command, kept across openings once given.
    choice: Option<Rc<Cell<Option<&'static str>>>>,
    /// Always a [`Entry::StartTask`] holding the query and the chosen agent.
    start: Entry,
}

impl Palette {
    /// The launcher over `entries`, each listed in its [`Entry::group`]; no agent, starting in
    /// no folder until [`Palette::with_agents`] and [`Palette::starting_in`] say otherwise.
    pub fn new(entries: Vec<Entry>) -> Palette {
        let mut p = Palette {
            query: String::new(),
            selected: 0,
            mode: Mode::Commands,
            agent: 0,
            scope: None,
            tasks: Vec::new(),
            panes: Vec::new(),
            branches: Vec::new(),
            merge_requests: Vec::new(),
            commands: Vec::new(),
            actions: Vec::new(),
            agents: Vec::new(),
            choice: None,
            start: Entry::StartTask {
                query: String::new(),
                cwd: PathBuf::new(),
                project: String::new(),
                agent: None,
            },
        };
        for entry in entries {
            let list = match entry.group() {
                Group::Tasks => &mut p.tasks,
                Group::Panes => &mut p.panes,
                Group::Branches => &mut p.branches,
                Group::MergeRequests => &mut p.merge_requests,
                // `+ Add` keeps all its entries in one list, split again in `groups`.
                Group::Commands | Group::NewPane | Group::OtherTasks => &mut p.commands,
                Group::Actions => &mut p.actions,
                Group::StartNew => continue,
            };
            list.push(Item::new(entry));
        }
        p.branches.truncate(MAX_BRANCHES);
        p
    }

    /// The palette in its `Add` mode, over [`add_entries`].
    pub fn add(entries: Vec<Entry>) -> Palette {
        Palette {
            mode: Mode::Add,
            ..Palette::new(entries)
        }
    }

    /// The agents the start row offers: those found on `PATH`, in [`AGENTS`] order.
    pub fn with_agents(mut self, agents: Vec<Agent>) -> Palette {
        self.agents = agents;
        self.agent = 0;
        self.sync_agent();
        self
    }

    /// Starts on the agent `choice` names, when it is on `PATH`, and keeps each `Tab` on the
    /// start row in it: the choice lasts the session.
    pub fn remembering(mut self, choice: Rc<Cell<Option<&'static str>>>) -> Palette {
        if let Some(i) = choice
            .get()
            .and_then(|command| self.agents.iter().position(|a| a.command == command))
        {
            self.agent = i;
        }
        self.choice = Some(choice);
        self.sync_agent();
        self
    }

    /// The start row carries the chosen agent.
    fn sync_agent(&mut self) {
        let chosen = self.chosen_agent().copied();
        if let Entry::StartTask { agent, .. } = &mut self.start {
            *agent = chosen;
        }
    }

    /// Where the start row creates its task, and the project it names ([`start_place`]).
    pub fn starting_in(mut self, cwd: PathBuf, project: String) -> Palette {
        if let Entry::StartTask {
            cwd: c, project: p, ..
        } = &mut self.start
        {
            *c = cwd;
            *p = project;
        }
        self
    }

    /// What the view draws, in order, each group with at least one entry.
    ///
    /// - Scoped: the task's actions the query's terms match.
    /// - Blank query: every task, in sidebar order, then every command.
    /// - Typed query: the tasks, panes, branches and merge requests holding every term, then
    ///   the commands fuzzy-matched; at most [`PER_GROUP`] per group, [`TOTAL`] in all; then
    ///   the start row.
    /// - `Add` mode: its entries fuzzy-matched, as one group.
    pub fn groups(&self) -> Vec<(Group, Vec<&Entry>)> {
        if self.mode == Mode::Add {
            let found = fuzzy_in(&self.commands, &self.query, usize::MAX);
            let (moved, new): (Vec<&Entry>, Vec<&Entry>) = found
                .into_iter()
                .partition(|e| matches!(e, Entry::MovePane { .. }));
            return non_empty(vec![(Group::NewPane, new), (Group::OtherTasks, moved)]);
        }
        let query = self.query.to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        if let Some(task) = self.scope {
            let actions = self
                .actions
                .iter()
                .filter(|i| matches!(i.entry, Entry::TaskAction { task: t, .. } if t == task))
                .filter(|i| i.matches(&terms))
                .map(|i| &i.entry)
                .collect();
            return non_empty(vec![(Group::Actions, actions)]);
        }
        if terms.is_empty() {
            return non_empty(vec![
                (Group::Tasks, self.tasks.iter().map(|i| &i.entry).collect()),
                (
                    Group::Commands,
                    self.commands.iter().map(|i| &i.entry).collect(),
                ),
            ]);
        }
        let mut left = TOTAL;
        let mut out = Vec::new();
        for (group, list) in [
            (Group::Tasks, &self.tasks),
            (Group::Panes, &self.panes),
            (Group::Branches, &self.branches),
            (Group::MergeRequests, &self.merge_requests),
        ] {
            if left == 0 {
                break;
            }
            let found: Vec<&Entry> = list
                .iter()
                .filter(|i| i.matches(&terms))
                .take(PER_GROUP.min(left))
                .map(|i| &i.entry)
                .collect();
            left -= found.len();
            out.push((group, found));
        }
        if left > 0 {
            let found = fuzzy_in(&self.commands, self.query.trim(), PER_GROUP.min(left));
            out.push((Group::Commands, found));
        }
        out.push((Group::StartNew, vec![&self.start]));
        non_empty(out)
    }

    /// The rows of [`Palette::groups`], in order: what the selection moves over.
    pub fn shown(&self) -> Vec<&Entry> {
        self.groups()
            .into_iter()
            .flat_map(|(_, list)| list)
            .collect()
    }

    pub fn chosen(&self) -> Option<&Entry> {
        self.shown().get(self.selected).copied()
    }

    /// The start row, while it shows (a typed query, unscoped, in the launcher): what `cmd-enter`
    /// runs from anywhere in the list.
    pub fn start_row(&self) -> Option<&Entry> {
        let shown =
            self.mode == Mode::Commands && self.scope.is_none() && !self.query.trim().is_empty();
        shown.then_some(&self.start)
    }

    /// The task the list is scoped to.
    pub fn scope(&self) -> Option<u64> {
        self.scope
    }

    /// The agents found on `PATH`, in [`AGENTS`] order.
    pub fn agents(&self) -> &[Agent] {
        &self.agents
    }

    /// The agent the start row runs; none means a shell.
    pub fn chosen_agent(&self) -> Option<&Agent> {
        self.agents.get(self.agent)
    }

    /// What the start row says.
    pub fn start_label(&self) -> String {
        match self.chosen_agent() {
            Some(_) => format!("Start a task: {}", self.query.trim()),
            None => "Start a shell task".to_owned(),
        }
    }

    /// `Tab`: on a task row, scopes the list to that task's actions; on the start row, the
    /// next agent. Elsewhere, nothing.
    pub fn tab(&mut self) {
        match self.chosen() {
            Some(&Entry::Tab { id, .. }) => {
                self.scope = Some(id);
                self.set_query(String::new());
            }
            Some(Entry::StartTask { .. }) if !self.agents.is_empty() => {
                self.agent = (self.agent + 1) % self.agents.len();
                self.sync_agent();
                if let Some(choice) = &self.choice {
                    choice.set(self.chosen_agent().map(|a| a.command));
                }
            }
            _ => {}
        }
    }

    /// Leaves the scope, clearing the query; false when there was none.
    pub fn back(&mut self) -> bool {
        let scoped = self.scope.take().is_some();
        if scoped {
            self.set_query(String::new());
        }
        scoped
    }

    /// The local branches of the open tasks' repositories, at most [`MAX_BRANCHES`]:
    /// [`Palette::groups`] runs on every render and must never scan an unbounded list.
    /// The highlighted row stays the same entry.
    pub fn set_branches(&mut self, branches: Vec<Entry>) {
        self.keeping_selection(|p| {
            p.branches = branches
                .into_iter()
                .take(MAX_BRANCHES)
                .map(Item::new)
                .collect();
        });
    }

    /// A merge request found for a task's branch, as it arrives; one already listed is not
    /// listed twice. The highlighted row stays the same entry.
    pub fn add_merge_request(&mut self, entry: Entry) {
        if self.merge_requests.len() < MAX_BRANCHES
            && !self.merge_requests.iter().any(|i| i.entry == entry)
        {
            self.keeping_selection(|p| p.merge_requests.push(Item::new(entry)));
        }
    }

    /// Runs `change` on the lists, then finds the highlighted entry again; gone, the selection
    /// stays at its place, within the rows.
    fn keeping_selection(&mut self, change: impl FnOnce(&mut Palette)) {
        let before = self.chosen().cloned();
        change(self);
        let shown = self.shown();
        let found = before.and_then(|entry| shown.iter().position(|e| **e == entry));
        let last = shown.len().saturating_sub(1);
        self.selected = found.unwrap_or(self.selected.min(last));
    }

    pub fn type_text(&mut self, text: &str) {
        let query = format!("{}{text}", self.query);
        self.set_query(query);
    }

    pub fn backspace(&mut self) {
        let mut query = std::mem::take(&mut self.query);
        query.pop();
        self.set_query(query);
    }

    /// A new query starts at the top, and the start row carries it.
    fn set_query(&mut self, query: String) {
        if let Entry::StartTask { query: q, .. } = &mut self.start {
            q.clone_from(&query);
        }
        self.query = query;
        self.selected = 0;
    }

    /// Moves the selection, wrapping at both ends.
    pub fn move_by(&mut self, delta: isize) {
        let n = self.shown().len();
        if n == 0 {
            return;
        }
        let n = n as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
    }
}

/// The entries of `list` `query` fuzzy-matches, best first, at most `cap`.
fn fuzzy_in<'a>(list: &'a [Item], query: &str, cap: usize) -> Vec<&'a Entry> {
    fuzzy::rank(query, list, |i| i.text.as_str())
        .into_iter()
        .take(cap)
        .map(|i| &i.entry)
        .collect()
}

/// The groups with at least one entry.
fn non_empty(groups: Vec<(Group, Vec<&Entry>)>) -> Vec<(Group, Vec<&Entry>)> {
    groups
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .collect()
}

/// What the palette overlay shows.
pub enum Shown {
    /// Boxed: the launcher is far larger than the other inputs.
    Commands(Box<Palette>),
    Problems(Vec<Problem>),
    /// A comment typed for a diff pane's line.
    Comment(CommentInput),
    /// A GitLab host, then its token.
    Token(TokenInput),
}

/// A GitLab token being added: the host first, then the token, never shown.
#[derive(Default)]
pub struct TokenInput {
    /// Once given, the token is asked for.
    pub host: Option<String>,
    pub text: String,
    /// Why the last host was not taken.
    pub problem: Option<String>,
}

/// The token is never shown, in no form a log or a screenshot could keep.
impl std::fmt::Debug for TokenInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenInput")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// What the token input says above its text: the step, and that the token needs scope `api`.
pub fn token_prompt(input: &TokenInput) -> String {
    match &input.host {
        None => "GitLab host, as in its URL (gitlab.com)  ·  ⏎ next  ·  ⎋ cancel".to_owned(),
        Some(host) => format!(
            "Personal access token for {}, with the api scope  ·  ⌘V paste  ·  ⏎ save  ·  ⎋ cancel",
            crate::diff::review::sanitize(host)
        ),
    }
}

/// What the input shows of its text: the host as typed, the token as dots.
pub fn token_shown(input: &TokenInput) -> String {
    match input.host {
        None => crate::diff::review::sanitize(&input.text),
        Some(_) => "•".repeat(input.text.chars().count().min(64)),
    }
}

/// The host typed, as `origin` URLs name it (a port allowed): no scheme, path, user or space.
pub fn host_of(text: &str) -> Option<String> {
    let host = text.trim().to_owned();
    let remote = sh1ft_forge::parse_remote(&format!("https://{host}/group/project"))?;
    (remote.host == host).then_some(host)
}

/// The comment being typed for the line under a diff pane's cursor.
pub struct CommentInput {
    /// The terminal whose diff pane gets the comment.
    pub terminal: String,
    /// Where it goes: `path:line`.
    pub target: String,
    pub text: String,
}

/// The text a key types into the palette's input, without control characters; none with
/// control or command held.
pub(crate) fn typed(key: &gpui::Keystroke) -> Option<String> {
    let m = key.modifiers;
    if m.control || m.platform {
        return None;
    }
    key.key_char
        .clone()
        .filter(|c| !c.chars().any(char::is_control))
        .or_else(|| {
            (key.key.chars().count() == 1).then(|| {
                if m.shift {
                    key.key.to_uppercase()
                } else {
                    key.key.clone()
                }
            })
        })
}

/// Creates a config file with `starter` in it when it does not exist; leaves one that does.
pub fn ensure_config_file(path: &Path, starter: &str) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| io::Write::write_all(&mut f, starter.as_bytes()))
}

/// A `file://` URL for a path, every byte but the unreserved ones and `/` escaped.
pub fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use sh1ft_config::{Config, KeymapMode};

    use super::*;
    use crate::keymap::KeymapView;

    /// The caps the launcher draws for action `wanted`.
    fn caps_of(entries: &[Entry], keymap: &KeymapView, wanted: &str) -> Option<Vec<String>> {
        entries.iter().find_map(|e| match e {
            Entry::Action { name, run, .. } if *name == wanted => keymap.caps(run),
            _ => None,
        })
    }

    fn strings(caps: &[&str]) -> Option<Vec<String>> {
        Some(caps.iter().map(|&c| c.to_owned()).collect())
    }

    #[test]
    fn entries_show_the_active_mode_binding() {
        let mut config = Config {
            keymap: KeymapMode::Prefix,
            ..Config::default()
        };
        let keymap = KeymapView::from_config(&config);
        let list = entries(&Workspace::default(), 0, &Config::default().theme);
        assert_eq!(
            caps_of(&list, &keymap, "split_right"),
            strings(&["⌃", "A", "-"]),
            "the prefix then its key"
        );
        config.keymap = KeymapMode::Default;
        let keymap = KeymapView::from_config(&config);
        let list = entries(&Workspace::default(), 0, &Config::default().theme);
        assert_eq!(caps_of(&list, &keymap, "split_right"), strings(&["⌘", "D"]));
        assert_eq!(
            caps_of(&list, &keymap, "split_down"),
            strings(&["⇧", "⌘", "D"])
        );
    }

    #[test]
    fn config_entries_and_problems_only_when_there_are_some() {
        let list = entries(&Workspace::default(), 0, &Config::default().theme);
        assert!(list.contains(&Entry::OpenConfig));
        assert!(!list.iter().any(|e| matches!(e, Entry::Problems(_))));
        let list = entries(&Workspace::default(), 2, &Config::default().theme);
        assert!(list.contains(&Entry::Problems(2)));
    }

    #[test]
    fn appearance_commands_need_a_pair() {
        let mut ws = Workspace::default();
        ws.appearance = AppearanceMode::Dark;
        let pair = ThemeChoice::LightDark {
            light: "sh1ft-light".into(),
            dark: "sh1ft-dark".into(),
        };
        let shown: Vec<(String, bool)> = entries(&ws, 0, &pair)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Appearance { mode, active } => Some((appearance_label(mode), active)),
                _ => None,
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Appearance: system".to_owned(), false),
                ("Appearance: light".to_owned(), false),
                ("Appearance: dark".to_owned(), true),
            ]
        );
        let single = ThemeChoice::Single("catppuccin-mocha".into());
        assert!(
            !entries(&ws, 0, &single)
                .iter()
                .any(|e| matches!(e, Entry::Appearance { .. }))
        );
    }

    fn appearance_label(mode: AppearanceMode) -> String {
        Entry::Appearance {
            mode,
            active: false,
        }
        .text()
    }

    #[test]
    fn the_config_file_is_created_once_with_its_starter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sh1ft/settings.json");
        ensure_config_file(&path, "{}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}\n");
        std::fs::write(&path, "{ \"font\": {} }\n").unwrap();
        ensure_config_file(&path, "{}\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ \"font\": {} }\n"
        );
    }

    #[test]
    fn file_urls_escape_spaces() {
        assert_eq!(
            file_url(Path::new("/Users/a b/.config/sh1ft/config")),
            "file:///Users/a%20b/.config/sh1ft/config"
        );
    }

    #[test]
    fn hosts_are_bare_names() {
        assert_eq!(
            host_of(" gitlab.example.invalid:8443 ").as_deref(),
            Some("gitlab.example.invalid:8443")
        );
        for bad in [
            "",
            "https://gitlab.example.invalid",
            "gitlab.example.invalid/x",
            "user@gitlab.example.invalid",
            "a b",
        ] {
            assert_eq!(host_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_token_is_never_shown() {
        let input = TokenInput {
            host: Some("gitlab.example.invalid".into()),
            text: "glpat-SECRET".into(),
            problem: None,
        };
        assert_eq!(token_shown(&input), "••••••••••••");
        assert!(!format!("{input:?}").contains("SECRET"));
        assert!(token_prompt(&input).contains("api scope"));
    }

    fn three_tasks() -> Workspace {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let terminal = |address: &str| TerminalInfo {
            address: address.into(),
            state: "live".into(),
            cwd: Some("/tmp".into()),
            ..TerminalInfo::default()
        };
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a"),
            terminal("b"),
            terminal("c"),
        ]));
        ws
    }

    #[test]
    fn add_lists_diff_nvim_shell_then_other_panes() {
        let mut ws = three_tasks();
        let here = ws.tabs[1].id;
        ws.select(here);
        let list = add_entries(&ws, 0);
        assert_eq!(
            list[..3],
            [
                Entry::AddDiff {
                    terminal: "b".into()
                },
                Entry::AddNvim,
                Entry::AddShell,
            ]
        );
        let moves: Vec<(&str, u64)> = list[3..]
            .iter()
            .map(|e| match e {
                Entry::MovePane { leaf, to, .. } => (leaf.as_str(), *to),
                other => panic!("not a move: {other:?}"),
            })
            .collect();
        assert_eq!(moves, [("a", here), ("c", here)]);
        assert_eq!(
            list.iter().map(Entry::text).take(3).collect::<Vec<_>>(),
            ["Diff", "nvim", "Shell"]
        );
        let p = Palette::add(list);
        assert_eq!(p.mode, Mode::Add);
        assert!(matches!(p.chosen(), Some(Entry::AddDiff { .. })));
        assert_eq!(group_names(&p), [Group::NewPane, Group::OtherTasks]);
    }

    #[test]
    fn a_query_keeps_new_panes_above_moved_ones() {
        let mut ws = three_tasks();
        ws.select(ws.tabs[1].id);
        let mut p = Palette::add(add_entries(&ws, 0));
        p.type_text("shell");
        let groups = p.groups();
        assert_eq!(groups[0].0, Group::NewPane);
        assert!(matches!(groups[0].1[..], [Entry::AddShell]));
        assert!(groups.iter().skip(1).all(|(g, _)| *g == Group::OtherTasks));
    }

    #[test]
    fn add_moves_terminals_never_diff_panes() {
        let mut ws = three_tasks();
        ws.open_diff("a").unwrap();
        let here = ws.tabs[1].id;
        ws.select(here);
        let moved: Vec<String> = add_entries(&ws, 0)
            .into_iter()
            .filter_map(|e| match e {
                Entry::MovePane { leaf, .. } => Some(leaf),
                _ => None,
            })
            .collect();
        assert_eq!(moved, ["a", "c"]);
    }

    #[test]
    fn the_diff_entry_follows_a_visible_terminal() {
        use sh1ft_hc::{CoreEvent, Status, TerminalInfo};
        let mut ws = three_tasks();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "b".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                status: Some(Status {
                    state: "working".into(),
                    app: "claude-code".into(),
                    ..Status::default()
                }),
                ..TerminalInfo::default()
            },
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "b".into()
            },
            "the agent first"
        );
        ws.minimize_focused();
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "a".into()
            },
            "a shelved agent gives way to a terminal in view"
        );
    }

    #[test]
    fn the_diff_entry_skips_a_terminal_without_a_folder() {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "b".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                ..TerminalInfo::default()
            },
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.focus("a");
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "b".into()
            },
            "the focused terminal has no folder: another one in view opens the diff"
        );
    }

    #[test]
    fn add_offers_no_diff_without_a_terminal() {
        let list = add_entries(&Workspace::default(), 0);
        assert_eq!(list, [Entry::AddNvim, Entry::AddShell]);
    }

    #[test]
    fn the_palette_restores_each_shelved_pane_and_says_fill() {
        let mut ws = three_tasks();
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.minimize_focused();
        let keymap = KeymapView::from_config(&Config::default());
        let list = entries(&ws, 0, &Config::default().theme);
        let restore = list.iter().find_map(|e| match e {
            Entry::Action {
                name: "restore_pane",
                label,
                run,
            } => Some((label.clone(), run.clone())),
            _ => None,
        });
        let (label, run) = restore.expect("a restore entry");
        assert!(label.starts_with("Restore pane: "), "{label}");
        assert_eq!(keymap.caps(&run), strings(&["⌥", "⌘", "1"]));
        assert!(matches!(run, Command::Action(a) if a.partial_eq(&crate::window::RestorePane(0))));
        let labels: Vec<String> = list.iter().map(Entry::text).collect();
        for wanted in ["Fill pane", "Add pane", "Minimize pane"] {
            assert!(labels.iter().any(|l| l == wanted), "{wanted}");
        }
    }

    /// The `stop_child` entry: its label and the terminal it stops.
    fn stop_entry(ws: &Workspace) -> Option<(String, String)> {
        entries(ws, 0, &Config::default().theme)
            .into_iter()
            .find_map(|e| match e {
                Entry::Action {
                    name: "stop_child",
                    label,
                    run: Command::Action(a),
                } => a
                    .as_any()
                    .downcast_ref::<crate::window::StopChild>()
                    .map(|s| (label, s.0.clone())),
                _ => None,
            })
    }

    #[test]
    fn the_palette_stops_only_a_focused_child() {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let mut ws = three_tasks();
        assert_eq!(stop_entry(&ws), None, "no child focused");
        ws.apply(&CoreEvent::Created(TerminalInfo {
            address: "d".into(),
            state: "live".into(),
            parent: Some("a".into()),
            die_with_parent: true,
            ..TerminalInfo::default()
        }));
        assert_eq!(stop_entry(&ws), None, "a hidden child is not focused");
        assert!(ws.open_child("d", true));
        assert_eq!(
            stop_entry(&ws),
            Some(("Stop child terminal".into(), "d".into()))
        );
    }

    #[test]
    fn typing_filters_and_moving_wraps() {
        let mut p = Palette::new(entries(&Workspace::default(), 0, &Config::default().theme));
        p.type_text("split r");
        assert!(matches!(
            p.chosen(),
            Some(Entry::Action {
                name: "split_right",
                ..
            })
        ));
        p.move_by(-1);
        assert_eq!(
            p.selected,
            p.shown().len() - 1,
            "up from the first wraps to the last"
        );
        p.backspace();
        assert_eq!(p.query, "split ");
        assert_eq!(p.selected, 0, "a new query starts at the top");
    }

    fn launcher(ws: &Workspace) -> Palette {
        Palette::new(entries(ws, 0, &Config::default().theme))
    }

    fn group_names(p: &Palette) -> Vec<Group> {
        p.groups().into_iter().map(|(g, _)| g).collect()
    }

    fn found(p: &Palette, wanted: Group) -> Vec<String> {
        p.groups()
            .into_iter()
            .filter(|(g, _)| *g == wanted)
            .flat_map(|(_, list)| list.into_iter().map(Entry::text))
            .collect()
    }

    fn set_project(ws: &mut Workspace, address: &str, checkout: &str, branch: &str) {
        let pane = ws.panes.iter_mut().find(|p| p.address == address).unwrap();
        pane.project = Some(crate::sections::Project {
            checkout: checkout.into(),
            repo: format!("{checkout}/.git").into(),
            branch: Some(branch.into()),
        });
    }

    /// `three_tasks()` with titles and projects: a date picker fix, a rooms page, a spa menu.
    fn named_tasks() -> Workspace {
        let mut ws = three_tasks();
        for (address, title, checkout, branch) in [
            (
                "a",
                "Fix the date picker",
                "/w/vaulnaire-booking",
                "fix/date-picker",
            ),
            ("b", "Rooms page", "/w/vaulnaire-rooms", "feat/rooms"),
            ("c", "Spa menu", "/w/marnegrise", "main"),
        ] {
            ws.panes
                .iter_mut()
                .find(|p| p.address == address)
                .unwrap()
                .title = title.into();
            set_project(&mut ws, address, checkout, branch);
        }
        ws
    }

    fn task_of(ws: &Workspace, address: &str) -> u64 {
        ws.tab_of(address).unwrap().id
    }

    fn branch(name: &str, task: Option<u64>) -> Entry {
        Entry::Branch {
            root: "/w/vaulnaire-booking".into(),
            name: name.into(),
            project: "vaulnaire-booking".into(),
            task,
        }
    }

    /// Selects the task row of `id`.
    fn select_task(p: &mut Palette, id: u64) {
        p.selected = p
            .shown()
            .iter()
            .position(|e| matches!(e, Entry::Tab { id: t, .. } if *t == id))
            .unwrap();
    }

    #[test]
    fn an_empty_query_lists_tasks_then_commands() {
        let ws = three_tasks();
        let p = launcher(&ws);
        assert_eq!(group_names(&p), [Group::Tasks, Group::Commands]);
        let tasks: Vec<u64> = p.groups()[0]
            .1
            .iter()
            .map(|e| match e {
                Entry::Tab { id, .. } => *id,
                other => panic!("not a task: {other:?}"),
            })
            .collect();
        let order: Vec<u64> = crate::sections::task_sections(&ws).ordered().collect();
        assert_eq!(tasks, order, "in sidebar order");
        assert_eq!(tasks.len(), 3);
    }

    #[test]
    fn every_term_must_match() {
        let ws = named_tasks();
        let mut p = launcher(&ws);
        p.set_branches(vec![
            branch("fix/date-picker", Some(task_of(&ws, "a"))),
            branch("feat/rooms", Some(task_of(&ws, "b"))),
        ]);
        p.type_text("picker DATE");
        assert_eq!(found(&p, Group::Tasks).len(), 1);
        assert!(found(&p, Group::Tasks)[0].starts_with("Fix the date picker"));
        assert_eq!(
            found(&p, Group::Branches),
            ["fix/date-picker vaulnaire-booking"]
        );
        let mut p = launcher(&ws);
        p.type_text("date rooms");
        assert!(
            found(&p, Group::Tasks).is_empty(),
            "rooms is not the date picker"
        );
    }

    #[test]
    fn groups_cap_at_five_and_seven_in_all() {
        let ws = three_tasks();
        let mut p = launcher(&ws);
        p.set_branches(
            (0..20)
                .map(|i| branch(&format!("feat/spa-{i}"), None))
                .collect(),
        );
        for i in 0..3 {
            p.add_merge_request(Entry::MergeRequest {
                url: format!("https://gitlab.example.invalid/hotel/spa/-/merge_requests/{i}"),
                title: format!("Spa offers {i}"),
                project: "vaulnaire-booking".into(),
                host: "gitlab.example.invalid".into(),
            });
        }
        p.type_text("spa");
        let sizes: Vec<(Group, usize)> = p
            .groups()
            .into_iter()
            .map(|(g, list)| (g, list.len()))
            .collect();
        assert_eq!(
            sizes,
            [
                (Group::Branches, 5),
                (Group::MergeRequests, 2),
                (Group::StartNew, 1)
            ]
        );
    }

    #[test]
    fn a_typed_query_always_ends_with_start_a_task() {
        let mut p = launcher(&three_tasks());
        p.type_text("fix the login");
        let groups = p.groups();
        let (group, list) = groups.last().unwrap();
        assert_eq!(*group, Group::StartNew);
        assert!(
            matches!(list[..], [Entry::StartTask { query, .. }] if query == "fix the login"),
            "{list:?}"
        );
    }

    #[test]
    fn a_blank_query_has_no_start_row() {
        let mut p = launcher(&three_tasks());
        p.type_text("   ");
        assert_eq!(group_names(&p), [Group::Tasks, Group::Commands]);
    }

    #[test]
    fn the_start_row_is_offered_only_while_it_shows() {
        let ws = three_tasks();
        let mut p = launcher(&ws);
        assert_eq!(p.start_row(), None, "a blank query has none");
        p.type_text("fix the login");
        p.selected = 0;
        assert!(
            matches!(p.start_row(), Some(Entry::StartTask { query, .. }) if query == "fix the login"),
            "from anywhere in the list"
        );
        assert_eq!(p.start_row(), p.shown().last().copied());
        let mut scoped = launcher(&ws);
        select_task(&mut scoped, task_of(&ws, "a"));
        scoped.tab();
        scoped.type_text("diff");
        assert_eq!(scoped.start_row(), None, "a scope has none");
        let mut add = Palette::add(add_entries(&ws, 0));
        add.type_text("sh");
        assert_eq!(add.start_row(), None, "`+ Add` has none");
    }

    #[test]
    fn tab_scopes_to_a_task_and_back_leaves() {
        let mut ws = three_tasks();
        let id = task_of(&ws, "b");
        ws.move_leaf("c", id);
        let mut p = launcher(&ws);
        select_task(&mut p, id);
        p.tab();
        assert_eq!(p.scope(), Some(id));
        let actions: Vec<(u64, TaskAction)> = p
            .shown()
            .into_iter()
            .map(|e| match e {
                Entry::TaskAction { task, action } => (*task, *action),
                other => panic!("not an action: {other:?}"),
            })
            .collect();
        assert_eq!(
            actions,
            [
                (id, TaskAction::ReviewDiff),
                (id, TaskAction::Shelve),
                (id, TaskAction::Close),
            ]
        );
        p.type_text("shel");
        assert_eq!(group_names(&p), [Group::Actions], "no start row in scope");
        assert_eq!(found(&p, Group::Actions), ["Shelve the task"]);
        assert!(p.back());
        assert_eq!(p.scope(), None);
        assert_eq!(p.query, "");
        assert_eq!(group_names(&p), [Group::Tasks, Group::Commands]);
        assert!(!p.back(), "no scope left to leave");
    }

    #[test]
    fn shelve_needs_another_pane_in_view() {
        let mut ws = three_tasks();
        let a = task_of(&ws, "a");
        let actions_of = |ws: &Workspace| {
            let mut p = launcher(ws);
            select_task(&mut p, a);
            p.tab();
            p.shown()
                .into_iter()
                .filter_map(|e| match e {
                    Entry::TaskAction { action, .. } => Some(*action),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(
            !actions_of(&ws).contains(&TaskAction::Shelve),
            "one pane: shelving it would do nothing"
        );
        ws.move_leaf("b", a);
        assert!(actions_of(&ws).contains(&TaskAction::Shelve));
        ws.minimize_focused();
        assert!(
            !actions_of(&ws).contains(&TaskAction::Shelve),
            "the other pane is on the shelf: one left in view"
        );
    }

    #[test]
    fn open_mr_needs_a_recorded_mr() {
        let mut ws = three_tasks();
        set_project(&mut ws, "a", "/w/vaulnaire-booking", "fix/date-picker");
        ws.mrs.insert(
            ("/w/vaulnaire-booking".into(), "fix/date-picker".into()),
            14,
        );
        let actions_of = |address: &str| {
            let mut p = launcher(&ws);
            select_task(&mut p, task_of(&ws, address));
            p.tab();
            p.shown()
                .into_iter()
                .filter_map(|e| match e {
                    Entry::TaskAction { action, .. } => Some(*action),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            actions_of("a"),
            [
                TaskAction::ReviewDiff,
                TaskAction::OpenMr,
                TaskAction::Close,
            ]
        );
        assert!(!actions_of("b").contains(&TaskAction::OpenMr));
    }

    #[test]
    fn tab_on_the_start_row_switches_agent() {
        let mut p = launcher(&three_tasks()).with_agents(vec![AGENTS[0], AGENTS[1]]);
        p.type_text("fix the login");
        p.move_by(-1);
        assert!(matches!(p.chosen(), Some(Entry::StartTask { .. })));
        assert_eq!(p.agent, 0);
        p.tab();
        assert_eq!(p.agent, 1);
        assert_eq!(p.chosen_agent().map(|a| a.name), Some("Codex"));
        p.tab();
        assert_eq!(p.agent, 0);
        assert_eq!(p.scope(), None, "the start row scopes nothing");
        assert_eq!(p.start_label(), "Start a task: fix the login");
    }

    #[test]
    fn no_agent_means_a_shell_task() {
        let mut p = launcher(&three_tasks()).with_agents(Vec::new());
        p.type_text("fix the login");
        p.move_by(-1);
        p.tab();
        assert_eq!(p.agent, 0);
        assert_eq!(p.chosen_agent(), None);
        assert_eq!(p.start_label(), "Start a shell task");
    }

    #[test]
    fn the_start_row_starts_in_the_current_task_folder() {
        let mut ws = named_tasks();
        let b = task_of(&ws, "b");
        ws.select(b);
        let home = Path::new("/Users/someone");
        assert_eq!(
            start_place(&ws, home),
            (PathBuf::from("/tmp"), "vaulnaire-rooms".to_owned())
        );
        assert_eq!(
            start_place(&Workspace::default(), home),
            (home.to_path_buf(), "someone".to_owned()),
            "home without a task"
        );
        let mut p = launcher(&ws).starting_in("/tmp".into(), "vaulnaire-rooms".into());
        p.type_text("x");
        assert!(matches!(
            p.groups().last().unwrap().1[..],
            [Entry::StartTask { cwd, project, .. }] if cwd == Path::new("/tmp") && project == "vaulnaire-rooms"
        ));
    }

    #[test]
    fn every_pane_of_every_task_is_searchable() {
        let mut ws = named_tasks();
        let a = task_of(&ws, "a");
        ws.move_leaf("b", a);
        let title = task_title(&ws, ws.tabs.iter().find(|t| t.id == a).unwrap());
        let mut p = launcher(&ws);
        p.type_text(&title);
        let panes: Vec<(String, String)> = p
            .groups()
            .into_iter()
            .filter(|(g, _)| *g == Group::Panes)
            .flat_map(|(_, list)| list)
            .map(|e| match e {
                Entry::Pane { leaf, task, .. } => (leaf.clone(), task.clone()),
                other => panic!("not a pane: {other:?}"),
            })
            .collect();
        assert_eq!(
            panes,
            [("a".to_owned(), title.clone()), ("b".to_owned(), title)],
            "both panes of the task, by its title"
        );
    }

    #[test]
    fn a_task_without_a_project_matches_its_folder() {
        use sh1ft_hc::{CoreEvent, Status, TerminalInfo};
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                status: Some(Status {
                    state: "working".into(),
                    app: "claude-code".into(),
                    title: "Spa menu".into(),
                    ..Status::default()
                }),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "b".into(),
                state: "live".into(),
                cwd: Some("/w/auberge-marnegrise".into()),
                ..TerminalInfo::default()
            },
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.focus("b");
        assert!(
            ws.pane("a").unwrap().project.is_none(),
            "the agent has no folder"
        );
        let mut p = launcher(&ws);
        p.type_text("marnegrise");
        assert_eq!(found(&p, Group::Tasks).len(), 1, "{:?}", p.groups());
    }

    /// The row shows the repository's name, not the worktree's folder: typing it finds the task.
    #[test]
    fn a_worktree_task_matches_its_repository_name() {
        let mut ws = three_tasks();
        ws.panes
            .iter_mut()
            .find(|p| p.address == "a")
            .unwrap()
            .project = Some(crate::sections::Project {
            checkout: "/w/feat-rooms".into(),
            repo: "/r/vaulnaire/.git".into(),
            branch: Some("feat/rooms".into()),
        });
        let mut p = launcher(&ws);
        p.type_text("vaulnaire");
        assert_eq!(found(&p, Group::Tasks).len(), 1, "{:?}", p.groups());
    }

    /// A blocked child opened beside its parent lends the task's entry neither its repo nor its
    /// branch: they stay the task's own, as its title and merge request do.
    #[test]
    fn an_opened_child_lends_its_task_entry_nothing() {
        use sh1ft_hc::{CoreEvent, Status, TerminalInfo};
        let project = |checkout: &str, repo: &str, branch: &str| {
            Some(crate::sections::Project {
                checkout: checkout.into(),
                repo: repo.into(),
                branch: Some(branch.into()),
            })
        };
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            address: "b".into(),
            state: "live".into(),
            parent: Some("a".into()),
            status: Some(Status {
                state: "blocked".into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }));
        for (address, own) in [
            (
                "a",
                project("/w/brumelonde", "/r/brumelonde/.git", "feat/spa"),
            ),
            (
                "b",
                project("/w/marnegrise", "/r/marnegrise/.git", "fix/rooms"),
            ),
        ] {
            if let Some(pane) = ws.panes.iter_mut().find(|p| p.address == address) {
                pane.project = own;
            }
        }
        assert!(ws.open_child("b", true));
        let entries = task_entries(&ws, &ws.tabs[0]);
        let Some(Entry::Tab { repo, branch, .. }) = entries.first() else {
            panic!("the task's row first: {entries:?}");
        };
        assert_eq!(repo.as_deref(), Some("brumelonde"));
        assert_eq!(branch.as_deref(), Some("feat/spa"));
    }

    /// A shell task has no agent to reply to; a task with one does.
    #[test]
    fn reply_to_the_agent_needs_an_agent() {
        use sh1ft_hc::{CoreEvent, Status, TerminalInfo};
        let actions_of = |ws: &Workspace, address: &str| {
            let mut p = launcher(ws);
            select_task(&mut p, task_of(ws, address));
            p.tab();
            p.shown()
                .into_iter()
                .filter_map(|e| match e {
                    Entry::TaskAction { action, .. } => Some(*action),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut ws = three_tasks();
        assert!(!actions_of(&ws, "a").contains(&TaskAction::ReplyToAgent));
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            cwd: Some("/tmp".into()),
            status: Some(Status {
                state: "working".into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }]));
        assert!(actions_of(&ws, "a").contains(&TaskAction::ReplyToAgent));
    }

    #[test]
    fn arrivals_keep_the_highlighted_entry() {
        let ws = named_tasks();
        let mut p = launcher(&ws);
        p.type_text("feat");
        p.set_branches(vec![branch("feat/rooms", None)]);
        let before = p.chosen().cloned();
        p.move_by(1);
        let picked = p.chosen().cloned();
        assert_ne!(picked, before);
        p.set_branches(vec![branch("feat/aaa", None), branch("feat/rooms", None)]);
        assert_eq!(
            p.chosen().cloned(),
            picked,
            "the same entry, at its new place"
        );
        p.add_merge_request(Entry::MergeRequest {
            url: "https://gitlab.example.invalid/hotel/rooms/-/merge_requests/3".into(),
            title: "!3 feat/rooms".into(),
            project: "gitlab.example.invalid/hotel/rooms".into(),
            host: "gitlab.example.invalid".into(),
        });
        assert_eq!(p.chosen().cloned(), picked);
        let at = p.selected;
        p.set_branches(Vec::new());
        assert!(
            p.selected <= at && p.selected < p.shown().len(),
            "gone: clamped"
        );
    }

    #[test]
    fn the_agent_choice_lasts_the_session() {
        let choice = Rc::new(Cell::new(None));
        let open = || {
            let mut p = launcher(&three_tasks())
                .with_agents(vec![AGENTS[0], AGENTS[1]])
                .remembering(choice.clone());
            p.type_text("fix the login");
            p.move_by(-1);
            p
        };
        let mut p = open();
        assert!(
            matches!(p.chosen(), Some(Entry::StartTask { agent: Some(a), .. }) if a.command == "claude")
        );
        p.tab();
        assert!(
            matches!(p.chosen(), Some(Entry::StartTask { agent: Some(a), .. }) if a.command == "codex")
        );
        let p = open();
        assert_eq!(p.chosen_agent().map(|a| a.command), Some("codex"), "kept");
        let p = launcher(&three_tasks())
            .with_agents(vec![AGENTS[0]])
            .remembering(choice.clone());
        assert_eq!(
            p.chosen_agent().map(|a| a.command),
            Some("claude"),
            "a choice no longer on PATH falls back to the first"
        );
    }

    #[test]
    fn branches_are_capped() {
        let mut p = launcher(&three_tasks());
        p.set_branches(
            (0..MAX_BRANCHES + 50)
                .map(|i| branch(&format!("b{i}"), None))
                .collect(),
        );
        assert_eq!(p.branches.len(), MAX_BRANCHES);
    }
}
