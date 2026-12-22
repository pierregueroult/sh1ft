//! The tabs and their panes: which terminals the window shows, how each tab splits them, which
//! tab is selected and which pane has its focus. The core decides which terminals exist;
//! `ui.json` keeps the rest.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sh1ft_api::ErrorCode;
use sh1ft_browser::fleet::is_task_key;
use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

use crate::appearance::AppearanceMode;
use crate::browser::{browser_leaf, browser_target};
use crate::diff::{diff_leaf, diff_target};
use crate::layout::{Dir, Direction, Layout, Rect, RemoveResult};
use crate::tab::{Shelved, Tab};
use crate::{sections, sidebar, theme};

/// Whether the window holds a terminal view for a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewState {
    #[default]
    None,
    Attached,
    /// The view stays, its stream ended (the kept program was lost): attach again when the
    /// new shell is there.
    Detached,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    pub address: String,
    /// The name it was started with, if any (`sh1ft run --name`).
    pub name: Option<String>,
    pub title: String,
    pub cwd: Option<PathBuf>,
    /// The checkout and repository `cwd` belongs to: the sidebar groups tabs by them.
    pub project: Option<sections::Project>,
    pub status: Option<Status>,
    /// Done or failed while on another pane, and not focused since.
    pub unseen: bool,
    /// The agent has run a turn since the pane appeared or its last agent ended (it reported
    /// `working`, `done` or `error`): idle before that, it still waits for its first prompt.
    /// Kept in `ui.json`.
    pub worked: bool,
    /// When the state last changed, ms since the epoch: the core's word for it, else when this
    /// window saw it change.
    pub since: Option<u64>,
    /// Confirmed by the core; panes loaded from `ui.json` are not until the first snapshot.
    pub live: bool,
    /// Foreground program name.
    pub program: Option<String>,
    /// The foreground program's argv, when it is not the terminal's own program (the shell).
    pub command: Option<Vec<String>>,
    /// The program it was started with: the file name of its record's `argv[0]`. Kept once its
    /// foreground is gone, so a finished command still has a name.
    pub launched: Option<String>,
    /// The program's pid as last seen: a snapshot with another one means a new program, and a
    /// new attach stream.
    pub pid: Option<u32>,
    pub view: ViewState,
    /// Started by sh1ft (it carries `LABEL`): removed from the core once finished.
    pub owned: bool,
    /// The terminal that started it, as the core says.
    pub parent: Option<String>,
    /// The core ends it when its parent's program ends.
    pub die_with_parent: bool,
    /// Its program's exit code, once finished.
    pub exit_code: Option<i32>,
    /// When it started, and when its program ended, ms since the epoch, as the core says (the
    /// end as this window saw it when the core's event carries none).
    pub created_ms: Option<u64>,
    pub finished_ms: Option<u64>,
    /// Its program ended: only a child keeps its pane then, until its task goes.
    pub finished: bool,
    /// The owner closed it for good (`cmd-w` on a child): no task holds it again, whatever
    /// the core says until it is gone.
    pub closed: bool,
    /// An agent, not a plain command: it reported a status, or its foreground program is one
    /// of [`AGENT_PROGRAMS`]. Never cleared once set.
    pub agent: bool,
}

/// The foreground programs that make a terminal an agent from its start, before its first
/// status.
const AGENT_PROGRAMS: [&str; 3] = ["claude", "codex", "vibe"];

/// A program's name from the path it was started by: its file name.
fn program_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Whether the foreground program `name` makes its terminal an agent.
pub fn is_agent_program(name: &str) -> bool {
    AGENT_PROGRAMS.contains(&name)
}

/// The shell's current folder when the core knows it, else the one it started in.
fn current_cwd(
    info_cwd: Option<&PathBuf>,
    foreground: Option<&sh1ft_hc::Foreground>,
) -> Option<PathBuf> {
    foreground
        .filter(|f| !f.cwd.is_empty())
        .map(|f| PathBuf::from(&f.cwd))
        .or_else(|| info_cwd.cloned())
}

impl Pane {
    fn new(address: &str) -> Pane {
        Pane {
            address: address.to_owned(),
            name: None,
            title: String::new(),
            cwd: None,
            project: None,
            status: None,
            unseen: false,
            worked: false,
            since: None,
            live: false,
            program: None,
            command: None,
            launched: None,
            pid: None,
            view: ViewState::None,
            owned: false,
            parent: None,
            die_with_parent: false,
            exit_code: None,
            created_ms: None,
            finished_ms: None,
            finished: false,
            closed: false,
            agent: false,
        }
    }

    /// A command, not an agent, whose program ended with a non-zero exit code: it waits for the
    /// owner on its task. A command stopped by a signal has no exit code and is no failure.
    pub fn failed_command(&self) -> bool {
        self.finished && !self.agent && self.exit_code.is_some_and(|code| code != 0)
    }

    /// `on_screen`: the pane has the focus, so a change of status is seen as it happens.
    fn update(&mut self, info: &TerminalInfo, on_screen: bool) {
        self.name.clone_from(&info.name);
        self.title = info.title.clone();
        self.set_cwd(current_cwd(info.cwd.as_ref(), info.foreground.as_ref()));
        self.owned = info.labels.contains_key(LABEL);
        self.parent.clone_from(&info.parent);
        self.die_with_parent = info.die_with_parent;
        self.exit_code = info.exit_code;
        self.finished = info.state == "finished";
        self.created_ms = info.created_ms.or(self.created_ms);
        self.finished_ms = info.finished_ms.or(self.finished_ms);
        if let Some(first) = info.argv.first() {
            self.launched = Some(program_name(first));
        }
        // What a pane already reports when first seen happened while nobody was watching it,
        // and was not missed either: it settles.
        let first_sight = !self.live;
        self.set_status(info.status.clone(), on_screen || first_sight);
        if info.status_ms.is_some() {
            self.since = info.status_ms;
        }
        self.pid = info.pid;
        self.set_foreground(info.foreground.as_ref());
        self.live = true;
    }

    /// The program in front: its name, and its argv unless it is the terminal's own program.
    fn set_foreground(&mut self, foreground: Option<&sh1ft_hc::Foreground>) {
        self.program = foreground.map(|f| f.name.clone());
        self.agent |= self.program.as_deref().is_some_and(is_agent_program);
        let pid = self.pid;
        self.command = foreground
            .filter(|f| pid.is_some_and(|pid| i64::from(pid) != i64::from(f.pid)))
            .map(|f| f.argv.clone());
    }

    fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        if cwd != self.cwd || (cwd.is_some() && self.project.is_none()) {
            self.project = cwd.as_deref().map(sections::project);
            self.cwd = cwd;
        } else if let Some(project) = self.project.as_mut() {
            // Same folder, maybe another branch: one small file to read.
            project.branch = sections::branch(&project.checkout);
        }
    }

    /// A new state ending a turn off screen leaves the pane unseen; any other new state, seen.
    fn set_status(&mut self, status: Option<Status>, on_screen: bool) {
        let state = |s: &Option<Status>| s.as_ref().map(|s| s.state.clone());
        if state(&status) != state(&self.status) {
            let ended = matches!(state(&status).as_deref(), Some("done" | "error"));
            self.unseen = ended && !on_screen;
            self.since = status.as_ref().map(|_| now_ms());
        }
        // A run turn marks the agent as started; a status gone (the agent ended or cleared it)
        // makes the next agent in this terminal a new one.
        match state(&status).as_deref() {
            Some("working" | "done" | "error") => self.worked = true,
            None => self.worked = false,
            Some(_) => {}
        }
        self.agent |= status.is_some();
        self.status = status;
    }
}

/// Now, in ms since the epoch, as the core counts.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 8 bytes from the system's random source, in lower-case hex; `None` if it fails.
fn random_key() -> Option<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// What the sidebar remembers between launches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    /// The sections and folders folded or opened against their default, by key.
    pub open: BTreeMap<String, bool>,
    /// The width dragged to; absent at the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// The sidebar is hidden.
    pub collapsed: bool,
}

impl SidebarPrefs {
    /// The saved width, held between the bounds; the default when none was saved.
    pub fn width(&self) -> f32 {
        self.width.map_or(theme::SIDEBAR_WIDTH, |w| {
            sidebar::clamp_width(w, f32::INFINITY)
        })
    }

    /// Remembers `width` held between the bounds; the default width is forgotten.
    pub fn set_width(&mut self, width: f32) {
        let width = sidebar::clamp_width(width, f32::INFINITY);
        self.width = (width != theme::SIDEBAR_WIDTH).then_some(width);
    }

    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
    }

    pub fn is_open(&self, key: &str, default: bool) -> bool {
        self.open.get(key).copied().unwrap_or(default)
    }

    /// Folds or opens `key`; back at its default, it is forgotten.
    pub fn toggle(&mut self, key: &str, default: bool) {
        let open = !self.is_open(key, default);
        if open == default {
            self.open.remove(key);
        } else {
            self.open.insert(key.to_owned(), open);
        }
    }
}

/// The label sh1ft puts on the terminals it starts; only those are `terminal.rm`ed when they
/// finish.
pub const LABEL: &str = "sh1ft";

/// What the window must do after an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// A terminal sh1ft started finished: `terminal.rm` it.
    Remove(String),
    Attach(String),
    Detach(String),
    /// An agent started waiting for the user while the window is in the background: say so.
    Announce(String),
}

/// A split asked for whose terminal has not shown up yet.
#[derive(Debug, Clone, PartialEq)]
struct PendingSplit {
    new: String,
    beside: String,
    dir: Dir,
    /// The new pane takes its tab's focus: the owner's own split. A child started with a
    /// pane never does, so an agent never redirects the owner's typing.
    focus: bool,
}

/// Splits whose terminal never came are forgotten past this many.
const PENDING_MAX: usize = 16;
/// How many removed addresses the workspace remembers.
const REMOVED_MAX: usize = 256;

/// How far up a chain of parents is followed.
const ANCESTRY_MAX: usize = 32;

/// What one resize step moves a boundary by, as a share of the tab.
pub const RESIZE_STEP: f32 = 0.05;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Workspace {
    pub panes: Vec<Pane>,
    pub tabs: Vec<Tab>,
    pub selected: Option<u64>,
    pub sidebar: SidebarPrefs,
    pub awake: crate::awake::Mode,
    /// The side of the theme pair picked from the palette.
    pub appearance: AppearanceMode,
    /// The merge request opened this session from each checkout and branch, by its number;
    /// not saved.
    pub mrs: BTreeMap<(PathBuf, String), u64>,
    next_id: u64,
    pending: Vec<PendingSplit>,
    /// The window is in the background: the focused pane is not on anyone's screen.
    away: bool,
    /// The last [`REMOVED_MAX`] terminals the core removed, oldest first: within one core
    /// lifetime it never reuses an address, so none of them may come back from a stale record.
    /// A new connection, maybe to a new core counting from `t1` again, forgets them
    /// ([`Workspace::forget_removed`]).
    removed: VecDeque<String>,
    /// How many snapshots were applied: a record older than the last one is stale.
    snapshots: u64,
}

const VERSION: u32 = 3;

/// `ui.json`, version 3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    tabs: Vec<SavedTab>,
    /// Index into `tabs`.
    selected: Option<usize>,
    #[serde(default)]
    sidebar: SidebarPrefs,
    #[serde(default)]
    awake: crate::awake::Mode,
    /// Absent in a file from before the palette's appearance: `System`.
    #[serde(default)]
    appearance: AppearanceMode,
    /// The terminals whose agent has run a turn ([`Pane::worked`]): back after a relaunch, an
    /// idle one settles instead of waiting for a first prompt again. Absent in older files.
    #[serde(default)]
    worked: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedTab {
    layout: Layout,
    focused: String,
    /// 0 in a file from before numbers: the load gives one.
    #[serde(default)]
    number: u8,
    #[serde(default)]
    shelf: Vec<Shelved>,
    /// [`Tab::key`]; absent in a file from before keys, or unusable: the load gives a new one.
    #[serde(default)]
    key: String,
}

/// `ui.json` version 1: one terminal per tab.
#[derive(Deserialize)]
struct SavedV1 {
    tabs: Vec<String>,
    selected: Option<String>,
}

impl SavedV1 {
    fn upgrade(self) -> Saved {
        let selected = self
            .selected
            .and_then(|s| self.tabs.iter().position(|a| *a == s));
        let tabs = self
            .tabs
            .into_iter()
            .map(|a| SavedTab {
                layout: Layout::Leaf(a.clone()),
                focused: a,
                number: 0,
                shelf: Vec::new(),
                key: String::new(),
            })
            .collect();
        Saved {
            version: VERSION,
            tabs,
            selected,
            sidebar: SidebarPrefs::default(),
            awake: crate::awake::Mode::default(),
            appearance: AppearanceMode::default(),
            worked: Vec::new(),
        }
    }
}

/// `ui.json` version 2: pinned terminals beside the tabs. A running pin's tab is among `tabs`,
/// so it loads as a task; the pins themselves (and the sidebar's `mode`) are left unread.
#[derive(Deserialize)]
struct SavedV2 {
    tabs: Vec<SavedTab>,
    selected: Option<usize>,
    #[serde(default)]
    sidebar: SidebarPrefs,
    #[serde(default)]
    awake: crate::awake::Mode,
}

impl SavedV2 {
    fn upgrade(self) -> Saved {
        Saved {
            version: VERSION,
            tabs: self.tabs,
            selected: self.selected,
            sidebar: self.sidebar,
            awake: self.awake,
            appearance: AppearanceMode::default(),
            worked: Vec::new(),
        }
    }
}

/// `ui.json` in any version this build reads, brought to the current one. `None` for a
/// broken file or a newer version.
fn parse_saved(bytes: &[u8]) -> Option<Saved> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    match value.get("version").map(serde_json::Value::as_u64) {
        Some(Some(3)) => serde_json::from_value::<Saved>(value).ok(),
        Some(Some(2)) => serde_json::from_value::<SavedV2>(value)
            .ok()
            .map(SavedV2::upgrade),
        None => serde_json::from_value::<SavedV1>(value)
            .ok()
            .map(SavedV1::upgrade),
        Some(_) => None,
    }
}

/// Where the workspace is kept, in the core's root folder.
pub fn ui_path(root: &Path) -> PathBuf {
    root.join("ui.json")
}

/// The appearance `ui.json` keeps, read on its own at launch so the first frame has it:
/// `System` for a missing, broken, older or newer file.
pub fn saved_appearance(path: &Path) -> AppearanceMode {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| parse_saved(&bytes))
        .map_or_else(AppearanceMode::default, |saved| saved.appearance)
}

impl Workspace {
    /// A missing, broken or newer file is an empty workspace. A pane listed twice stays in its
    /// first tab, ratios are brought back in range, a focus on no pane goes to the first one.
    pub fn load(path: &Path) -> Workspace {
        let Some(saved) = std::fs::read(path)
            .ok()
            .and_then(|bytes| parse_saved(&bytes))
        else {
            return Workspace::default();
        };
        let mut ws = Workspace {
            sidebar: saved.sidebar,
            awake: saved.awake,
            appearance: saved.appearance,
            ..Workspace::default()
        };
        let worked: HashSet<String> = saved.worked.into_iter().collect();
        let selected = saved.selected;
        let mut seen = HashSet::new();
        for (i, saved_tab) in saved.tabs.into_iter().enumerate() {
            let SavedTab {
                mut layout,
                focused,
                number,
                shelf,
                key,
            } = saved_tab;
            layout.sanitize();
            let mut tab = Tab {
                id: 0,
                key: String::new(),
                number,
                layout,
                focused,
                zoomed: false,
                shelf,
            };
            let leaves: Vec<String> = tab.leaves().into_iter().map(str::to_owned).collect();
            let mut empty = false;
            for address in leaves {
                if seen.insert(address.clone()) {
                    continue;
                }
                // `ui.json` keeps no parents: nothing is a child yet, the first shelved pane
                // comes back.
                let back = ws.comes_back(&tab);
                if tab.forget_back(&address, back) == RemoveResult::Empty {
                    empty = true;
                    break;
                }
            }
            if empty {
                continue;
            }
            if !tab.layout.contains(&tab.focused) {
                tab.focused = tab.visible()[0].to_owned();
            }
            ws.panes
                .extend(tab.leaves().into_iter().map(|address| Pane {
                    worked: worked.contains(address),
                    ..Pane::new(address)
                }));
            tab.id = ws.new_id();
            tab.key = if is_task_key(&key) && ws.tab_by_key(&key).is_none() {
                key
            } else {
                ws.fresh_key()
            };
            if selected == Some(i) {
                ws.selected = Some(tab.id);
            }
            ws.tabs.push(tab);
        }
        ws.renumber();
        if ws.selected.is_none() {
            ws.selected = ws.tabs.first().map(|t| t.id);
        }
        ws
    }

    /// Keeps the first tab holding each number of 1 to 9; the others, older files' tabs among
    /// them, take the lowest free one in tab order.
    fn renumber(&mut self) {
        let mut taken = HashSet::new();
        for tab in &mut self.tabs {
            if !(1..=9).contains(&tab.number) || !taken.insert(tab.number) {
                tab.number = 0;
            }
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].number == 0 {
                self.tabs[i].number = self.free_number();
            }
        }
    }

    /// The lowest of 1 to 9 no tab holds, else 0.
    fn free_number(&self) -> u8 {
        (1..=9)
            .find(|n| self.tabs.iter().all(|t| t.number != *n))
            .unwrap_or(0)
    }

    /// Drops every terminal `ui.json` named, for a launch after a clean quit: they were all
    /// stopped. The sidebar, the awake mode and the appearance stay.
    pub fn forget_terminals(&mut self) {
        self.panes.clear();
        self.tabs.clear();
        self.selected = None;
        self.pending.clear();
    }

    /// What `ui.json` keeps.
    pub fn saved(&self) -> Saved {
        Saved {
            version: VERSION,
            tabs: self.tabs.iter().filter_map(|t| self.saved_tab(t)).collect(),
            selected: self.saved_selection(),
            sidebar: self.sidebar.clone(),
            awake: self.awake,
            appearance: self.appearance,
            worked: self
                .panes
                .iter()
                .filter(|p| p.worked)
                .map(|p| p.address.clone())
                .collect(),
        }
    }

    /// The selected tab's index among the saved ones: tabs holding only diff panes are not
    /// saved.
    fn saved_selection(&self) -> Option<usize> {
        let id = self.selected?;
        let kept: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| self.saved_tab(t).is_some())
            .map(|t| t.id)
            .collect();
        kept.iter()
            .position(|k| *k == id)
            .or_else(|| (!kept.is_empty()).then_some(0))
    }

    /// Writes a temporary file beside `path`, then renames it over.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.saved())?)?;
        std::fs::rename(&tmp, path)
    }

    /// Applies a core event; tabs left without a selection select their first, as a task
    /// promoted after the last one went would otherwise stay unselected.
    pub fn apply(&mut self, event: &CoreEvent) -> Vec<Effect> {
        let effects = self.apply_event(event);
        if self.selected_index().is_none() {
            self.selected = self.tabs.first().map(|t| t.id);
        }
        effects
    }

    fn apply_event(&mut self, event: &CoreEvent) -> Vec<Effect> {
        match event {
            CoreEvent::Snapshot(infos) => self.snapshot(infos),
            CoreEvent::Created(info) => {
                self.upsert(info);
                Vec::new()
            }
            CoreEvent::Status { terminal, status } => {
                let on_screen = self.on_screen(terminal);
                let away = self.away;
                let Some(pane) = self.pane_mut(terminal) else {
                    return Vec::new();
                };
                let waits =
                    |p: &Pane| sections::pane_section(p) == Some(sections::Section::Attention);
                let before = waits(pane);
                pane.set_status(status.clone(), on_screen);
                if away && !before && waits(pane) {
                    vec![Effect::Announce(terminal.clone())]
                } else {
                    Vec::new()
                }
            }
            CoreEvent::Title { terminal, title } => {
                if let Some(pane) = self.pane_mut(terminal) {
                    pane.title = title.clone();
                }
                Vec::new()
            }
            CoreEvent::Foreground {
                terminal,
                foreground,
            } => {
                if let Some(pane) = self.pane_mut(terminal) {
                    pane.set_foreground(foreground.as_ref());
                    let cwd = current_cwd(pane.cwd.as_ref(), foreground.as_ref());
                    pane.set_cwd(cwd);
                }
                Vec::new()
            }
            CoreEvent::Finished {
                terminal,
                exit_code,
            } => {
                let mut effects = self.finish(terminal, *exit_code);
                effects.extend(self.settle());
                effects
            }
            CoreEvent::Removed { terminal } => {
                if !self.removed.contains(terminal) {
                    if self.removed.len() >= REMOVED_MAX {
                        self.removed.pop_front();
                    }
                    self.removed.push_back(terminal.clone());
                }
                self.remove_pane(terminal);
                self.settle()
            }
            CoreEvent::Lost { terminal } => match self.pane_mut(terminal) {
                Some(pane) => {
                    pane.pid = None;
                    if pane.view == ViewState::Attached {
                        pane.view = ViewState::Detached;
                        vec![Effect::Detach(terminal.clone())]
                    } else {
                        Vec::new()
                    }
                }
                None => Vec::new(),
            },
            CoreEvent::Restarted(info) => {
                self.upsert(info);
                match self.pane_mut(&info.address) {
                    Some(pane) if pane.view != ViewState::None => {
                        pane.view = ViewState::Attached;
                        vec![Effect::Attach(info.address.clone())]
                    }
                    _ => Vec::new(),
                }
            }
            CoreEvent::Turn { .. }
            | CoreEvent::Other { .. }
            | CoreEvent::Missed
            | CoreEvent::Heartbeat
            | CoreEvent::Closed => Vec::new(),
        }
    }

    /// Records what the window did with a pane's view.
    pub fn set_view(&mut self, address: &str, view: ViewState) {
        if let Some(pane) = self.pane_mut(address) {
            pane.view = view;
        }
    }

    pub fn pane(&self, address: &str) -> Option<&Pane> {
        self.panes.iter().find(|p| p.address == address)
    }

    fn pane_mut(&mut self, address: &str) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.address == address)
    }

    pub fn tab_of(&self, address: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.holds(address))
    }

    pub fn selected_tab(&self) -> Option<&Tab> {
        let id = self.selected?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn selected_tab_mut(&mut self) -> Option<&mut Tab> {
        let id = self.selected?;
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn focused_pane(&self) -> Option<&Pane> {
        self.pane(&self.selected_tab()?.focused)
    }

    pub fn set_away(&mut self, away: bool) {
        self.away = away;
    }

    /// The pane someone is looking at: the focused one, while the window is in front.
    fn on_screen(&self, address: &str) -> bool {
        !self.away && self.focused_address() == Some(address)
    }

    /// The focused pane has been seen, unless the window is in the background.
    pub fn mark_seen(&mut self) {
        if self.away {
            return;
        }
        let Some(address) = self.focused_address().map(str::to_owned) else {
            return;
        };
        if let Some(pane) = self.pane_mut(&address) {
            pane.unseen = false;
        }
    }

    pub fn focused_address(&self) -> Option<&str> {
        self.focused_pane().map(|p| p.address.as_str())
    }

    /// The selected tab's focused leaf: a terminal's address, or a diff pane's leaf.
    pub fn focused_leaf(&self) -> Option<&str> {
        self.selected_tab().map(|t| t.focused.as_str())
    }

    /// The selected task's terminal, as [`Workspace::tab_pane`] picks it: the focused one, the
    /// one a focused diff pane follows, else the task's first.
    pub fn focused_terminal(&self) -> Option<&Pane> {
        self.tab_pane(self.selected_tab()?)
    }

    /// The pane a tab stands for in lists: its focused terminal, else the terminal of its
    /// focused diff pane, else its first terminal.
    pub fn tab_pane(&self, tab: &Tab) -> Option<&Pane> {
        self.pane(&tab.focused)
            .or_else(|| diff_target(&tab.focused).and_then(|t| self.pane(t)))
            .or_else(|| tab.leaves().into_iter().find_map(|a| self.pane(a)))
    }

    /// Opens the diff pane of `terminal` right of it and focuses it: `Some(true)`. One open
    /// already is focused: `Some(false)`. `None` when no tab holds `terminal`.
    pub fn open_diff(&mut self, terminal: &str) -> Option<bool> {
        let leaf = diff_leaf(terminal);
        if self.tab_of(&leaf).is_some() {
            self.focus(&leaf);
            return Some(false);
        }
        // Only a running terminal gets a diff pane, beside it in the tree.
        self.pane(terminal)?;
        self.tab_of(terminal)?;
        self.focus(terminal);
        let tab = self.tabs.iter_mut().find(|t| t.layout.contains(terminal))?;
        tab.layout.split(terminal, Dir::Row, &leaf);
        tab.focused = leaf;
        tab.zoomed = false;
        self.selected = Some(tab.id);
        Some(true)
    }

    /// Shows the browser pane of the task keyed `task` right of `beside` (else of the task's
    /// focused pane): `Some(true)`. Already there, in the tree or on the shelf: `Some(false)`,
    /// left where it is unless `focus`. `None` for an unknown task.
    pub fn open_browser(&mut self, task: &str, beside: &str, focus: bool) -> Option<bool> {
        let leaf = browser_leaf(task);
        if self.tab_of(&leaf).is_some() {
            if focus {
                self.focus(&leaf);
            }
            return Some(false);
        }
        let tab = self.tabs.iter_mut().find(|t| t.key == task)?;
        let beside = if tab.layout.contains(beside) {
            beside.to_owned()
        } else {
            tab.focused.clone()
        };
        tab.layout.split(&beside, Dir::Row, &leaf);
        if focus {
            tab.focused = leaf;
            tab.zoomed = false;
            self.selected = Some(tab.id);
        }
        Some(true)
    }

    /// Closes a leaf that is no terminal (a diff pane): its sibling takes its place.
    pub fn close_leaf(&mut self, leaf: &str) {
        if self.pane(leaf).is_none() {
            self.remove_leaf(leaf);
        }
    }

    /// The most urgent status among a tab's panes.
    pub fn tab_status(&self, tab: &Tab) -> Option<&Status> {
        let statuses: Vec<&Status> = tab
            .leaves()
            .into_iter()
            .filter_map(|a| self.pane(a)?.status.as_ref())
            .collect();
        let state = sidebar::urgent(statuses.iter().map(|s| Some(s.state.as_str())));
        match state {
            Some(state) => statuses.into_iter().find(|s| s.state == state),
            None => statuses.into_iter().next(),
        }
    }

    /// Selects the pane's tab and focuses it there, back from the shelf if it was on it; moving
    /// off a zoomed pane unzooms.
    pub fn focus(&mut self, address: &str) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.holds(address)) else {
            return;
        };
        if let Some(i) = tab.shelf.iter().position(|s| s.leaf == address) {
            tab.restore(i);
        } else if tab.focused != address {
            tab.focused = address.to_owned();
            tab.zoomed = false;
        }
        self.selected = Some(tab.id);
    }

    /// Focuses the pane across the focused one's edge, if any.
    pub fn focus_dir(&mut self, dir: Direction, area: Rect) {
        let Some(tab) = self.selected_tab() else {
            return;
        };
        if let Some(next) = tab.layout.neighbor(&tab.focused, dir, area) {
            self.focus(&next);
        }
    }

    /// Moves the focused pane's boundary one step; `min` is the smallest pane, in pixels.
    pub fn resize_focused(&mut self, dir: Direction, area: Rect, min: (f32, f32)) -> bool {
        let Some(tab) = self.selected_tab_mut() else {
            return false;
        };
        let focused = tab.focused.clone();
        tab.layout.resize(&focused, dir, RESIZE_STEP, area, min)
    }

    /// A lone pane has nothing to hide: zoom needs two.
    pub fn toggle_zoom(&mut self) {
        if let Some(tab) = self.selected_tab_mut() {
            tab.zoomed = !tab.zoomed && matches!(tab.layout, Layout::Split { .. });
        }
    }

    /// Splits the focused leaf (a terminal or a diff pane) for the terminal `new`: placed now if
    /// it is already here alone in its own tab (its `created` came first), else when it appears.
    pub fn split_focused(&mut self, dir: Dir, new: &str) {
        let Some(beside) = self.focused_leaf().map(str::to_owned) else {
            return;
        };
        if beside == new {
            return;
        }
        let alone = Layout::Leaf(new.to_owned());
        let lone_tab = self
            .tabs
            .iter()
            .position(|t| t.layout == alone && t.shelf.is_empty());
        if lone_tab.is_none() && self.tab_of(new).is_some() {
            return;
        }
        self.push_pending(new, beside, dir, true);
        if let Some(i) = lone_tab {
            self.tabs.remove(i);
            self.place(new);
        }
    }

    /// Opens the child `new` started with a pane (`sh1ft run --pane`) in its task's tree beside
    /// `parent`, or beside its nearest ancestor a tab holds: off the shelf now when it is
    /// already there, else when it appears. The selection and the tab's focus stay. Nothing when
    /// no ancestor sits in a task.
    pub fn expect_child_pane(&mut self, new: &str, parent: &str) {
        if new == parent || self.expand_child(new) || self.tab_of(new).is_some() {
            return;
        }
        let beside = if self.tab_of(parent).is_some() {
            Some(parent.to_owned())
        } else {
            self.placed_ancestor(parent).map(str::to_owned)
        };
        if let Some(beside) = beside {
            self.push_pending(new, beside, Dir::Row, false);
            if self.pane(new).is_some() {
                self.place(new);
            }
        }
    }

    fn push_pending(&mut self, new: &str, beside: String, dir: Dir, focus: bool) {
        if self.pending.len() >= PENDING_MAX {
            self.pending.remove(0);
        }
        self.pending.push(PendingSplit {
            new: new.to_owned(),
            beside,
            dir,
            focus,
        });
    }

    /// Puts a pane no tab holds: beside the pane a pending split waits on (the tab's focused
    /// pane when that one is on the shelf), else in a new tab, unless it is a child: it goes on
    /// its task's shelf then ([`Workspace::shelve_child`]).
    pub fn place(&mut self, address: &str) {
        if self.tab_of(address).is_some() {
            return;
        }
        if let Some(i) = self.pending.iter().position(|p| p.new == address) {
            let split = self.pending.remove(i);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.holds(&split.beside)) {
                // Its pane went to the shelf meanwhile: beside the focused one instead.
                let beside = if tab.layout.contains(&split.beside) {
                    split.beside
                } else {
                    tab.focused.clone()
                };
                tab.layout.split(&beside, split.dir, address);
                if split.focus {
                    tab.focused = address.to_owned();
                }
                tab.zoomed = false;
                return;
            }
        }
        if self.task_of_child(address).is_some() {
            self.shelve_child(address);
            return;
        }
        let id = self.new_id();
        let key = self.fresh_key();
        let number = self.free_number();
        self.tabs.push(Tab {
            id,
            key,
            number,
            layout: Layout::Leaf(address.to_owned()),
            focused: address.to_owned(),
            zoomed: false,
            shelf: Vec::new(),
        });
    }

    /// Puts a child no tab holds on its task's shelf, beside its nearest ancestor there for
    /// when it is restored: never focused, never selected. Not one the owner closed, nor one
    /// that ended well (nothing left to show).
    fn shelve_child(&mut self, address: &str) {
        let Some(pane) = self.pane(address) else {
            return;
        };
        if pane.closed
            || (pane.finished && !pane.failed_command())
            || self.tab_of(address).is_some()
        {
            return;
        }
        let Some(id) = self.task_of_child(address) else {
            return;
        };
        let beside = self.placed_ancestor(address).map(str::to_owned);
        if let Some(tab) = self.tab_mut(id) {
            tab.shelf.push(Shelved {
                leaf: address.to_owned(),
                beside,
                dir: Dir::Row,
                after: true,
            });
        }
    }

    /// Takes `leaf` onto its tab's shelf; the last pane in the tree stays.
    pub fn minimize_leaf(&mut self, leaf: &str) -> bool {
        self.tabs
            .iter_mut()
            .find(|t| t.layout.contains(leaf))
            .is_some_and(|tab| tab.minimize(leaf))
    }

    /// Takes the focused pane onto its tab's shelf; the last pane in the tree stays.
    pub fn minimize_focused(&mut self) -> bool {
        let Some(tab) = self.selected_tab_mut() else {
            return false;
        };
        let focused = tab.focused.clone();
        tab.minimize(&focused)
    }

    /// Brings back the `i`th of [`Workspace::shelf_chips`]: a shelved pane goes back in the
    /// tree, a pane hidden by the zoom unzooms and takes the focus.
    pub fn restore(&mut self, i: usize) -> bool {
        let Some(tab) = self.selected_tab_mut() else {
            return false;
        };
        if tab.restore(i).is_some() {
            return true;
        }
        let hidden = hidden_by_zoom(tab)
            .get(i - tab.shelf.len())
            .map(|a| (*a).to_owned());
        let Some(leaf) = hidden else {
            return false;
        };
        tab.focused = leaf;
        tab.zoomed = false;
        true
    }

    /// The selected tab's shelved panes in the order they went, then, while it is zoomed, the
    /// panes the zoom hides, in tree order.
    pub fn shelf_chips(&self) -> Vec<String> {
        let Some(tab) = self.selected_tab() else {
            return Vec::new();
        };
        tab.shelf
            .iter()
            .map(|s| s.leaf.as_str())
            .chain(hidden_by_zoom(tab))
            .map(str::to_owned)
            .collect()
    }

    /// `cmd-1`..`cmd-9`, from 0: the task holding that number; none holds it, nothing changes.
    pub fn select_index(&mut self, i: usize) {
        let id = self
            .tabs
            .iter()
            .find(|t| usize::from(t.number) == i + 1)
            .map(|t| t.id);
        if id.is_some() {
            self.selected = id;
        }
    }

    /// Selects a tab by its id.
    pub fn select(&mut self, id: u64) {
        if self.tabs.iter().any(|t| t.id == id) {
            self.selected = Some(id);
        }
    }

    pub fn select_next(&mut self) {
        self.step(true);
    }

    pub fn select_prev(&mut self) {
        self.step(false);
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected?;
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Next or previous tab, wrapping; with none selected, the first or the last.
    fn step(&mut self, forward: bool) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        let next = match (self.selected_index(), forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.selected = Some(self.tabs[next].id);
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// The task holding this key, if any.
    pub fn tab_by_key(&self, key: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.key == key)
    }

    /// A key no task holds. Should the system's random source fail, the clock and the id
    /// counter stand in: a key only has to be unique here, it is not a secret.
    fn fresh_key(&mut self) -> String {
        loop {
            let key = random_key().unwrap_or_else(|| {
                let id = self.new_id();
                format!("{:016x}", now_ms().rotate_left(20) ^ id)
            });
            if self.tab_by_key(&key).is_none() {
                return key;
            }
        }
    }

    /// Replaces the set: saved layouts for known terminals, new ones placed, unknown ones
    /// dropped, finished ones dropped (and `Remove`d) unless they are children of a task (a
    /// failed command new to the window goes on its task's shelf), detached views attached
    /// again once their new shell runs.
    fn snapshot(&mut self, infos: &[TerminalInfo]) -> Vec<Effect> {
        self.snapshots = self.snapshots.wrapping_add(1);
        let mut effects = Vec::new();
        let stale: Vec<String> = self
            .panes
            .iter()
            .filter(|p| !infos.iter().any(|i| i.address == p.address))
            .map(|p| p.address.clone())
            .collect();
        for address in &stale {
            self.remove_pane(address);
        }
        let mut fresh = Vec::new();
        for info in infos {
            let seen = self.pane(&info.address).map(|p| p.pid);
            if seen.is_none() {
                fresh.push(info.address.as_str());
            }
            let pane = self.record(info);
            if !pane.finished {
                effects.extend(reattach(pane, seen.flatten(), info.pid));
            }
        }
        // Live terminals first: a finished one is a child only once its parent has a place.
        effects.extend(self.settle());
        for info in infos.iter().filter(|i| i.state == "finished") {
            if self.tab_of(&info.address).is_some() {
                effects.extend(self.finish(&info.address, info.exit_code));
            }
        }
        // A failure that ended while the window was away still waits for the owner; one it
        // knew already was seen, maybe closed.
        for address in fresh {
            self.shelve_child(address);
        }
        effects.extend(self.settle());
        effects
    }

    fn upsert(&mut self, info: &TerminalInfo) {
        self.record(info);
        self.place(&info.address);
    }

    /// Updates the terminal's pane, made if new, without placing it.
    fn record(&mut self, info: &TerminalInfo) -> &mut Pane {
        let on_screen = self.on_screen(&info.address);
        let i = match self.panes.iter().position(|p| p.address == info.address) {
            Some(i) => i,
            None => {
                self.panes.push(Pane::new(&info.address));
                self.panes.len() - 1
            }
        };
        let pane = &mut self.panes[i];
        pane.update(info, on_screen);
        pane
    }

    /// A terminal's program ended. A child that ended well leaves its task (tree or shelf) and
    /// keeps its record, for its parent to read; a failed command stays where it is, its last
    /// screen kept, until the owner closes it or its task goes. Any other terminal goes,
    /// `Remove`d if sh1ft started it.
    fn finish(&mut self, address: &str, exit_code: Option<i32>) -> Vec<Effect> {
        let Some(pane) = self.pane_mut(address) else {
            return Vec::new();
        };
        pane.finished = true;
        pane.exit_code = exit_code;
        pane.finished_ms.get_or_insert_with(now_ms);
        let owned = pane.owned;
        // One the owner closed is out of every task already.
        let stays = pane.failed_command();
        if self.task_of_child(address).is_some() {
            self.pending.retain(|p| p.new != address);
            if stays && self.tab_of(address).is_some() {
                return Vec::new();
            }
            // Nothing left to show: the window lets its view go.
            if let Some(pane) = self.pane_mut(address) {
                pane.view = ViewState::None;
            }
            self.remove_leaf(address);
            return Vec::new();
        }
        self.remove_pane(address);
        if owned {
            vec![Effect::Remove(address.to_owned())]
        } else {
            Vec::new()
        }
    }

    /// Decides every pane no tab holds and no task keeps as a child: a live one gets a tab, a
    /// finished one goes (`Remove`d if sh1ft started it). A live one the core ends with its
    /// parent waits for its own end out of sight. Parents come before their children, whose
    /// task they may become. A child whose parent went: finished, it goes; ending with its
    /// parent, it leaves its task's tree or shelf. A live child no tab holds goes on its task's
    /// shelf, unless the owner closed it.
    fn settle(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        loop {
            if let Some(next) = self.next_loose() {
                let Some(pane) = self.pane(&next) else {
                    break;
                };
                if pane.finished {
                    effects.extend(self.drop_pane(&next));
                } else {
                    self.place(&next);
                }
            } else if let Some(next) = self.next_orphaned() {
                if self.pane(&next).is_some_and(|p| p.finished) {
                    effects.extend(self.drop_pane(&next));
                } else {
                    self.remove_leaf(&next);
                }
            } else {
                break;
            }
        }
        // Shelving places no parent and drops nothing: one pass is enough.
        for address in self.unshelved() {
            self.shelve_child(&address);
        }
        effects
    }

    /// The next pane no tab holds and no task keeps as a child that must be decided: a finished
    /// one, or a live one that outlives its parent and the owner did not close. Parents first;
    /// only a loop of parents leaves none without a loose parent.
    fn next_loose(&self) -> Option<String> {
        let loose: Vec<&str> = self
            .panes
            .iter()
            .filter(|p| p.finished || !(p.die_with_parent || p.closed))
            .map(|p| p.address.as_str())
            .filter(|a| self.tab_of(a).is_none() && self.task_of_child(a).is_none())
            .collect();
        let waits = |a: &&str| {
            self.pane(a)
                .and_then(|p| p.parent.as_deref())
                .is_some_and(|parent| parent != *a && loose.contains(&parent))
        };
        loose
            .iter()
            .find(|a| !waits(a))
            .or(loose.first())
            .map(|a| (*a).to_owned())
    }

    /// The next pane a tab holds that was a child and whose parent went: finished (a failure
    /// left behind), or ending with its parent.
    fn next_orphaned(&self) -> Option<String> {
        self.panes
            .iter()
            .filter(|p| p.finished || (p.die_with_parent && p.parent.is_some()))
            .map(|p| p.address.as_str())
            .find(|a| self.tab_of(a).is_some() && self.task_of_child(a).is_none())
            .map(str::to_owned)
    }

    /// The live children no tab holds, in arrival order: [`Workspace::shelve_child`] decides
    /// which go on their task's shelf.
    fn unshelved(&self) -> Vec<String> {
        self.panes
            .iter()
            .filter(|p| !p.finished)
            .map(|p| p.address.as_str())
            .filter(|a| self.tab_of(a).is_none() && self.task_of_child(a).is_some())
            .map(str::to_owned)
            .collect()
    }

    /// Drops a pane for good, `Remove`d from the core if sh1ft started it.
    fn drop_pane(&mut self, address: &str) -> Option<Effect> {
        let owned = self.pane(address).is_some_and(|p| p.owned);
        self.remove_pane(address);
        owned.then(|| Effect::Remove(address.to_owned()))
    }

    /// The terminals `address` descends from, nearest first, as far as the panes know them:
    /// the chain stops at an unknown terminal, a loop, or [`ANCESTRY_MAX`] steps.
    fn ancestors(&self, address: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut next = self.pane(address).and_then(|p| p.parent.as_deref());
        while let Some(parent) = next {
            if parent == address || out.contains(&parent) || out.len() >= ANCESTRY_MAX {
                break;
            }
            out.push(parent);
            next = self.pane(parent).and_then(|p| p.parent.as_deref());
        }
        out
    }

    /// The nearest ancestor of `address` that a tab holds (in its tree or on its shelf).
    fn placed_ancestor(&self, address: &str) -> Option<&str> {
        self.ancestors(address)
            .into_iter()
            .find(|a| self.tab_of(a).is_some())
    }

    /// The task a child terminal belongs to: the one holding it (on its shelf or in its tree,
    /// where the owner may have moved it), else the one holding its nearest ancestor that sits
    /// in a task (once it ended well, out of every task). `None` without such an ancestor: no
    /// child then, even if a tab holds it.
    pub fn task_of_child(&self, address: &str) -> Option<u64> {
        let family = self.tab_of(self.placed_ancestor(address)?)?.id;
        Some(self.tab_of(address).map_or(family, |t| t.id))
    }

    /// The children of a task, wherever down the chain and wherever they sit, finished ones
    /// included, in the order they appeared.
    pub fn children_of(&self, tab: u64) -> Vec<&Pane> {
        self.panes
            .iter()
            .filter(|p| self.task_of_child(&p.address) == Some(tab))
            .collect()
    }

    /// [`Workspace::children_of`] for every task in one pass, by task id: what a render reads
    /// once instead of asking for each task.
    pub fn children_by_task(&self) -> HashMap<u64, Vec<&Pane>> {
        let mut out: HashMap<u64, Vec<&Pane>> = HashMap::new();
        for pane in &self.panes {
            if let Some(tab) = self.task_of_child(&pane.address) {
                out.entry(tab).or_default().push(pane);
            }
        }
        out
    }

    /// The children of `tab` open in its tree, in the order they appeared: the crew marks
    /// their faces open.
    pub fn open_children(&self, tab: &Tab) -> Vec<&Pane> {
        let visible = tab.visible();
        self.panes
            .iter()
            .filter(|p| visible.contains(&p.address.as_str()))
            .filter(|p| self.task_of_child(&p.address) == Some(tab.id))
            .collect()
    }

    /// Whether `address` was started from a terminal of a task, wherever it sits.
    pub fn is_child(&self, address: &str) -> bool {
        self.task_of_child(address).is_some()
    }

    /// Whether `address` is a known terminal whose program has not ended: only such a one
    /// keeps an API token in the window.
    pub fn runs(&self, address: &str) -> bool {
        self.pane(address).is_some_and(|p| !p.finished)
    }

    /// Whether the window keeps a view and a stream watch for `address`: it runs, or it is a
    /// failed command a task still holds, its last screen shown.
    pub fn shows(&self, address: &str) -> bool {
        self.runs(address) || (self.pane(address).is_some() && self.tab_of(address).is_some())
    }

    /// Whether `address` descends from `ancestor`; never from itself.
    pub fn is_descendant(&self, ancestor: &str, address: &str) -> bool {
        self.ancestors(address).contains(&ancestor)
    }

    /// Whether the record `child.run` returned for `address` is news: no pane has it yet and
    /// the core has not removed it already (an `--rm` child gone before the run's answer).
    fn is_unseen_start(&self, address: &str) -> bool {
        self.pane(address).is_none() && !self.removed.iter().any(|a| a == address)
    }

    /// The count of snapshots applied, for [`Workspace::child_started`] to tell a record taken
    /// before the last one.
    pub fn snapshots(&self) -> u64 {
        self.snapshots
    }

    /// Forgets the removed addresses: for a new connection, maybe to a new core that counts
    /// from `t1` again.
    pub fn forget_removed(&mut self) {
        self.removed.clear();
    }

    /// `caller`'s `child.run` started `address`, asked when [`Workspace::snapshots`] was
    /// `snapshots_then`; true when its record must be applied as a `created` event (the core's
    /// own has not come yet). With `pane`, it opens beside the caller without changing the
    /// selected task: off its shelf now when the core's event came first, else through a split
    /// that waits for that record. Nothing for one the core removed already, nor once a snapshot came
    /// since: that is the core's truth, and a child it missed gets its own `created` after.
    pub fn child_started(
        &mut self,
        address: &str,
        caller: &str,
        pane: bool,
        snapshots_then: u64,
    ) -> bool {
        if self.pane(address).is_some() {
            if pane {
                self.expand_child(address);
            }
            return false;
        }
        if self.snapshots != snapshots_then || !self.is_unseen_start(address) {
            return false;
        }
        if pane {
            self.expect_child_pane(address, caller);
        }
        true
    }

    /// The descendants of `ancestor` among the panes, finished ones included, in the order
    /// they appeared.
    pub fn descendants(&self, ancestor: &str) -> Vec<&Pane> {
        self.panes
            .iter()
            .filter(|p| self.is_descendant(ancestor, &p.address))
            .collect()
    }

    /// The address of the terminal `child` names for `caller`: an address first, else the
    /// latest of the caller's descendants with that name. `NotAChild` unless what it resolves
    /// to descends from `caller`, so an unknown terminal and a stranger read the same.
    pub fn resolve_child(&self, caller: &str, child: &str) -> Result<String, ErrorCode> {
        let resolved = match self.pane(child) {
            Some(pane) => Some(pane.address.as_str()),
            None => self
                .descendants(caller)
                .into_iter()
                .rev()
                .find(|p| p.name.as_deref() == Some(child))
                .map(|p| p.address.as_str()),
        };
        match resolved {
            Some(address) if self.is_descendant(caller, address) => Ok(address.to_owned()),
            _ => Err(ErrorCode::NotAChild),
        }
    }

    /// Takes a child off its task's shelf into the tree, right of its nearest ancestor there
    /// when that one is in the tree, else right of the task's focused pane. The selection and
    /// the tab's focus stay, so an agent never redirects the owner's typing (`sh1ft run
    /// --pane`); the owner's own click focuses the child instead ([`Workspace::focus`]). False
    /// for a terminal that is no child or not on a shelf.
    pub fn expand_child(&mut self, address: &str) -> bool {
        let Some(id) = self.task_of_child(address) else {
            return false;
        };
        let ancestor = self.placed_ancestor(address).map(str::to_owned);
        let Some(tab) = self.tab_mut(id) else {
            return false;
        };
        let Some(i) = tab.shelf.iter().position(|s| s.leaf == address) else {
            return false;
        };
        tab.shelf.remove(i);
        let beside = ancestor
            .filter(|a| tab.layout.contains(a))
            .unwrap_or_else(|| tab.focused.clone());
        tab.layout.insert(&beside, Dir::Row, address, true);
        tab.zoomed = false;
        true
    }

    /// The owner closes a child for good: out of its task's tree or shelf, never put back. Its
    /// record stays readable by its parent until the core drops it or the task goes; the
    /// window kills it if it still runs. False for a terminal that is no child.
    pub fn close_child(&mut self, address: &str) -> bool {
        if !self.is_child(address) {
            return false;
        }
        if let Some(pane) = self.pane_mut(address) {
            pane.closed = true;
        }
        self.pending.retain(|p| p.new != address);
        self.remove_leaf(address);
        true
    }

    /// Which shelved pane of `tab` comes back when its tree's last pane goes, as an index into
    /// its shelf: the first of the task's own panes, never a child while one is there; with
    /// only children left, the one nearest the task (fewest ancestors), the first on a tie.
    fn comes_back(&self, tab: &Tab) -> usize {
        let shelf = &tab.shelf;
        shelf
            .iter()
            .position(|s| !self.is_child(&s.leaf))
            .or_else(|| (0..shelf.len()).min_by_key(|&i| (self.ancestors(&shelf[i].leaf).len(), i)))
            .unwrap_or(0)
    }

    /// A tab as `ui.json` keeps it: without its diff and browser panes, in the tree or on the
    /// shelf, never restored; `None` when nothing else is left. A diff pane leaving the tree empty brings
    /// back the pane [`Workspace::comes_back`] picks.
    fn saved_tab(&self, tab: &Tab) -> Option<SavedTab> {
        let mut kept = tab.clone();
        for leaf in tab.leaves() {
            if diff_target(leaf).is_some() || browser_target(leaf).is_some() {
                let back = self.comes_back(&kept);
                if kept.forget_back(leaf, back) == RemoveResult::Empty {
                    return None;
                }
            }
        }
        let focused = match diff_target(&tab.focused) {
            Some(terminal) if kept.layout.contains(terminal) => terminal.to_owned(),
            Some(_) => kept.visible().first()?.to_string(),
            None if kept.layout.contains(&kept.focused) => kept.focused.clone(),
            None => kept.visible().first()?.to_string(),
        };
        Some(SavedTab {
            layout: kept.layout,
            focused,
            number: tab.number,
            shelf: kept.shelf,
            key: tab.key.clone(),
        })
    }

    /// Drops a pane: its sibling takes its place and, if it had the focus, the focus. A tab
    /// left empty goes; a selected one passes the selection to the next tab, else the previous.
    fn remove_pane(&mut self, address: &str) {
        self.panes.retain(|p| p.address != address);
        self.pending.retain(|p| p.new != address);
        self.remove_leaf(address);
    }

    /// Moves a pane to task `to`: out of its own task (tree or shelf), in right of the pane
    /// `to` has focused, which takes the focus, and `to` is selected. A terminal's diff pane in
    /// the same task comes along, right of it. A task left empty goes and its number is free
    /// again. False when the pane is already in `to` or either is unknown.
    pub fn move_leaf(&mut self, leaf: &str, to: u64) -> bool {
        let Some(target) = self.tab_mut(to).map(|t| t.focused.clone()) else {
            return false;
        };
        self.move_leaf_to(leaf, &target, Direction::Right)
    }

    /// Moves a pane out of its own task (tree or shelf) to `side` of the pane `target` in
    /// another task's tree, which is selected; the pane takes the focus there. A terminal's diff
    /// pane in the same task comes along, on the far side of it. A task left empty goes. False
    /// when either is unknown or both share a task.
    pub fn move_leaf_to(&mut self, leaf: &str, target: &str, side: Direction) -> bool {
        let Some(from) = self.tab_of(leaf).map(|t| t.id) else {
            return false;
        };
        let Some(to) = self
            .tabs
            .iter()
            .find(|t| t.layout.contains(target))
            .map(|t| t.id)
        else {
            return false;
        };
        // A browser pane shows its own task's browser: it never moves to another task.
        if from == to || browser_target(leaf).is_some() {
            return false;
        }
        let diff = Some(diff_leaf(leaf))
            .filter(|d| self.pane(leaf).is_some() && self.tab_of(d).is_some_and(|t| t.id == from));
        self.remove_leaf(leaf);
        if let Some(d) = &diff {
            self.remove_leaf(d);
        }
        let Some(tab) = self.tab_mut(to) else {
            return false;
        };
        tab.layout.insert(target, side.axis(), leaf, side.forward());
        if let Some(d) = &diff {
            tab.layout.insert(leaf, side.axis(), d, side.forward());
        }
        tab.focused = leaf.to_owned();
        tab.zoomed = false;
        self.selected = Some(to);
        true
    }

    /// Exchanges two panes of the selected task's tree; `a` takes the focus.
    pub fn swap_leaves(&mut self, a: &str, b: &str) -> bool {
        let Some(tab) = self.selected_tab_mut() else {
            return false;
        };
        if !tab.layout.swap(a, b) {
            return false;
        }
        tab.focused = a.to_owned();
        true
    }

    /// Moves a pane of the selected task's tree to `side` of another one there; it takes the
    /// focus. False for a pane beside itself, or either not in that tree.
    pub fn move_beside(&mut self, leaf: &str, target: &str, side: Direction) -> bool {
        let Some(tab) = self.selected_tab_mut() else {
            return false;
        };
        if leaf == target || !tab.layout.contains(leaf) || !tab.layout.contains(target) {
            return false;
        }
        if !matches!(tab.layout.remove(leaf), RemoveResult::Removed { .. }) {
            return false;
        }
        tab.layout.insert(target, side.axis(), leaf, side.forward());
        tab.focused = leaf.to_owned();
        tab.zoomed = false;
        true
    }

    /// Swaps the focused pane with the one across its edge, which keeps the focus. Not while
    /// it fills the task.
    pub fn move_focused(&mut self, dir: Direction, area: Rect) -> bool {
        let Some(tab) = self.selected_tab() else {
            return false;
        };
        if tab.zoomed {
            return false;
        }
        let focused = tab.focused.clone();
        let Some(next) = tab.layout.neighbor(&focused, dir, area) else {
            return false;
        };
        self.swap_leaves(&focused, &next)
    }

    /// Takes a leaf out of its tab's layout, as [`Workspace::remove_pane`] says. A tab left
    /// with no terminal but its browser pane goes too ([`only_browser_left`]).
    fn remove_leaf(&mut self, address: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.holds(address)) else {
            return;
        };
        let back = self.comes_back(&self.tabs[i]);
        let closes = match self.tabs[i].forget_back(address, back) {
            RemoveResult::Empty => true,
            RemoveResult::Removed { .. } => only_browser_left(&self.tabs[i]),
            RemoveResult::Absent => false,
        };
        if !closes {
            return;
        }
        let tab = self.tabs.remove(i);
        if self.selected == Some(tab.id) {
            let neighbor = self
                .tabs
                .get(i)
                .or_else(|| i.checked_sub(1).and_then(|p| self.tabs.get(p)));
            self.selected = neighbor.map(|t| t.id);
        }
    }
}

/// Whether no terminal is left in `tab`, only its browser pane and maybe diff panes: a task
/// closes with its last terminal, its browser ending with it.
fn only_browser_left(tab: &Tab) -> bool {
    let leaves = tab.leaves();
    leaves.iter().any(|l| browser_target(l).is_some())
        && leaves
            .iter()
            .all(|l| browser_target(l).is_some() || diff_target(l).is_some())
}

/// The panes of the tree a zoom hides: all but the focused one, while zoomed.
fn hidden_by_zoom(tab: &Tab) -> Vec<&str> {
    if !tab.zoomed {
        return Vec::new();
    }
    tab.visible()
        .into_iter()
        .filter(|a| *a != tab.focused)
        .collect()
}

/// Lost and Restarted may both fall in a `missed` window: the snapshot's pid tells what happened.
/// No program: the stream is dead, detach. Another program than the one attached: its stream
/// was closed, attach again.
fn reattach(tab: &mut Pane, seen: Option<u32>, now: Option<u32>) -> Vec<Effect> {
    let address = || tab.address.clone();
    match (tab.view, now) {
        (ViewState::Attached, None) => {
            tab.view = ViewState::Detached;
            vec![Effect::Detach(address())]
        }
        (ViewState::Attached, Some(pid)) if seen.is_some_and(|seen| seen != pid) => {
            vec![Effect::Detach(address()), Effect::Attach(address())]
        }
        (ViewState::Detached, Some(_)) => {
            tab.view = ViewState::Attached;
            vec![Effect::Attach(address())]
        }
        _ => Vec::new(),
    }
}

/// OSC title, else the foreground program, else the address.
pub fn display_title(tab: &Pane, info: Option<&TerminalInfo>) -> String {
    let title = info.map_or(tab.title.as_str(), |i| i.title.as_str());
    if !title.is_empty() {
        return title.to_owned();
    }
    let program = info
        .and_then(|i| i.foreground.as_ref().map(|f| f.name.as_str()))
        .or(tab.program.as_deref());
    match program {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => tab.address.clone(),
    }
}

#[cfg(test)]
mod tests {
    use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

    use super::*;
    use crate::layout::{Dir, Layout};

    /// A terminal sh1ft started (it carries sh1ft's label).
    fn info(address: &str, state: &str) -> TerminalInfo {
        TerminalInfo {
            labels: [(LABEL.to_owned(), "1".to_owned())].into(),
            ..foreign(address, state)
        }
    }

    /// A terminal started by someone else on sh1ft's core (`hc run` in a sh1ft shell).
    fn foreign(address: &str, state: &str) -> TerminalInfo {
        TerminalInfo {
            address: address.into(),
            state: state.into(),
            pid: Some(100),
            ..TerminalInfo::default()
        }
    }

    fn foreground(name: &str, cwd: &str) -> sh1ft_hc::Foreground {
        sh1ft_hc::Foreground {
            pid: 200,
            name: name.into(),
            argv: vec![name.into()],
            cwd: cwd.into(),
        }
    }

    /// A finished terminal sh1ft did not start stays in the core for its owner to read.
    #[test]
    fn foreign_finished_terminals_are_not_removed() {
        let mut ws = Workspace::default();
        let effects = ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            foreign("t2", "finished"),
            foreign("t3", "live"),
        ]));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(
            order(&ws),
            ["t1", "t3"],
            "a foreign live terminal still gets a tab"
        );
        let effects = ws.apply(&CoreEvent::Finished {
            terminal: "t3".into(),
            exit_code: Some(0),
        });
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(order(&ws), ["t1"]);
    }

    /// cmd-t opens where the shell is now, not where it started.
    #[test]
    fn a_pane_knows_the_program_it_runs_unless_it_is_the_shell() {
        let mut ws = Workspace::default();
        let mut htop = info("t1", "running");
        htop.pid = Some(10);
        htop.foreground = Some(sh1ft_hc::Foreground {
            pid: 11,
            name: "htop".into(),
            argv: vec!["htop".into(), "-d".into(), "10".into()],
            cwd: "/x".into(),
        });
        let mut shell = info("t2", "running");
        shell.pid = Some(20);
        shell.foreground = Some(sh1ft_hc::Foreground {
            pid: 20,
            name: "zsh".into(),
            argv: vec!["-zsh".into()],
            cwd: "/x".into(),
        });
        ws.apply(&CoreEvent::Snapshot(vec![htop, shell]));
        assert_eq!(
            ws.pane("t1").unwrap().command.as_deref(),
            Some(&["htop".to_owned(), "-d".into(), "10".into()][..])
        );
        assert_eq!(ws.pane("t2").unwrap().command, None);
    }

    #[test]
    fn cwd_follows_the_foreground() {
        let mut ws = Workspace::default();
        let mut started = info("t1", "live");
        started.cwd = Some("/start".into());
        ws.apply(&CoreEvent::Snapshot(vec![started.clone()]));
        assert_eq!(ws.panes[0].cwd.as_deref(), Some(Path::new("/start")));
        ws.apply(&CoreEvent::Foreground {
            terminal: "t1".into(),
            foreground: Some(foreground("zsh", "/work/project")),
        });
        assert_eq!(ws.panes[0].cwd.as_deref(), Some(Path::new("/work/project")));
        started.foreground = Some(foreground("zsh", "/work/other"));
        ws.apply(&CoreEvent::Snapshot(vec![started]));
        assert_eq!(ws.panes[0].cwd.as_deref(), Some(Path::new("/work/other")));
    }

    #[test]
    fn a_pane_follows_a_switch_of_branch_in_place() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let head = dir.path().join(".git/HEAD");
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
        let cwd = dir.path().to_str().unwrap().to_owned();
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        let moved = |ws: &mut Workspace, program: &str| {
            ws.apply(&CoreEvent::Foreground {
                terminal: "t1".into(),
                foreground: Some(foreground(program, &cwd)),
            })
        };
        moved(&mut ws, "zsh");
        let branch = |ws: &Workspace| ws.panes[0].project.as_ref().unwrap().branch.clone();
        assert_eq!(branch(&ws).as_deref(), Some("main"));
        std::fs::write(&head, "ref: refs/heads/feature\n").unwrap();
        // `git switch` ran and the shell came back: same folder, new branch.
        moved(&mut ws, "git");
        moved(&mut ws, "zsh");
        assert_eq!(branch(&ws).as_deref(), Some("feature"));
    }

    fn live(addresses: &[&str]) -> CoreEvent {
        CoreEvent::Snapshot(addresses.iter().map(|a| info(a, "live")).collect())
    }

    /// Every pane, tab by tab.
    fn order(ws: &Workspace) -> Vec<&str> {
        ws.tabs.iter().flat_map(|t| t.layout.leaves()).collect()
    }

    /// The selected tab's focused pane.
    fn sel(ws: &Workspace) -> Option<&str> {
        ws.focused_pane().map(|p| p.address.as_str())
    }

    fn saved(addresses: &[&str], selected: Option<&str>) -> Workspace {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let json = serde_json::json!({"tabs": addresses, "selected": selected});
        std::fs::write(&path, json.to_string()).unwrap();
        Workspace::load(&path)
    }

    #[test]
    fn a_program_started_later_is_the_pane_command() {
        let mut ws = Workspace::default();
        let mut shell = info("t1", "live");
        shell.pid = Some(10);
        ws.apply(&CoreEvent::Snapshot(vec![shell]));
        ws.apply(&CoreEvent::Foreground {
            terminal: "t1".into(),
            foreground: Some(sh1ft_hc::Foreground {
                pid: 11,
                name: "htop".into(),
                argv: vec!["htop".into()],
                cwd: "/x".into(),
            }),
        });
        assert_eq!(
            ws.pane("t1").unwrap().command.as_deref(),
            Some(&["htop".to_owned()][..])
        );
        ws.apply(&CoreEvent::Foreground {
            terminal: "t1".into(),
            foreground: Some(sh1ft_hc::Foreground {
                pid: 10,
                name: "zsh".into(),
                argv: vec!["-zsh".into()],
                cwd: "/x".into(),
            }),
        });
        assert_eq!(ws.pane("t1").unwrap().command, None, "back at the shell");
    }

    #[test]
    fn keep_awake_is_saved_and_follows_working_agents() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a", "b"]));
        assert!(!crate::awake::working(&ws));
        report(&mut ws, "b", "working");
        assert!(crate::awake::working(&ws));
        report(&mut ws, "b", "done");
        assert!(!crate::awake::working(&ws));
        ws.awake = crate::awake::Mode::Auto;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        assert_eq!(Workspace::load(&path).awake, crate::awake::Mode::Auto);
        let (_dir, old) = write(serde_json::json!({"version": 2, "tabs": [], "selected": null}));
        assert_eq!(Workspace::load(&old).awake, crate::awake::Mode::Off);
    }

    #[test]
    fn snapshot_keeps_saved_order_and_appends_new() {
        let mut ws = saved(&["t3", "t1"], Some("t1"));
        let effects = ws.apply(&live(&["t1", "t2", "t3"]));
        assert_eq!(order(&ws), ["t3", "t1", "t2"]);
        assert_eq!(sel(&ws), Some("t1"));
        assert!(effects.is_empty(), "{effects:?}");
        assert!(ws.panes.iter().all(|p| p.live));
    }

    /// Review Focus 4: entries for terminals gone while the app was closed.
    #[test]
    fn stale_saved_entries_dropped() {
        let mut ws = saved(&["t1", "t9", "t2"], Some("t9"));
        ws.apply(&live(&["t1", "t2"]));
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(sel(&ws), Some("t2"), "the next neighbor");
    }

    #[test]
    fn finished_in_snapshot_emits_remove() {
        let mut ws = saved(&["t1", "t2"], Some("t1"));
        let effects = ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            info("t2", "finished"),
        ]));
        assert_eq!(order(&ws), ["t1"]);
        assert_eq!(effects, [Effect::Remove("t2".into())]);
    }

    #[test]
    fn finished_event_removes_and_reselects_neighbor() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2", "t3"]));
        ws.focus("t3");
        let effects = ws.apply(&CoreEvent::Finished {
            terminal: "t3".into(),
            exit_code: Some(0),
        });
        assert_eq!(effects, [Effect::Remove("t3".into())]);
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(sel(&ws), Some("t2"), "no next: the previous");
        ws.apply(&CoreEvent::Finished {
            terminal: "t1".into(),
            exit_code: None,
        });
        ws.apply(&CoreEvent::Finished {
            terminal: "t2".into(),
            exit_code: None,
        });
        assert_eq!(sel(&ws), None);
    }

    #[test]
    fn status_event_updates_tab() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        let status = Status {
            state: "blocked".into(),
            kind: Some("permission".into()),
            app: "claude-code".into(),
            ..Status::default()
        };
        ws.apply(&CoreEvent::Status {
            terminal: "t1".into(),
            status: Some(status.clone()),
        });
        assert_eq!(ws.panes[0].status, Some(status));
    }

    fn report(ws: &mut Workspace, terminal: &str, state: &str) {
        ws.apply(&CoreEvent::Status {
            terminal: terminal.into(),
            status: Some(Status {
                state: state.into(),
                ..Status::default()
            }),
        });
    }

    fn unseen(ws: &Workspace, address: &str) -> bool {
        ws.pane(address).unwrap().unseen
    }

    #[test]
    fn an_agent_done_off_screen_stays_unseen_until_focused() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t1");
        report(&mut ws, "t2", "working");
        report(&mut ws, "t2", "done");
        assert!(unseen(&ws, "t2"));
        ws.mark_seen();
        assert!(unseen(&ws, "t2"), "t1 has the focus");
        ws.focus("t2");
        ws.mark_seen();
        assert!(!unseen(&ws, "t2"));
    }

    #[test]
    fn an_agent_done_while_the_window_is_away_waits_to_be_seen() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.focus("t1");
        ws.set_away(true);
        report(&mut ws, "t1", "done");
        ws.mark_seen();
        assert!(unseen(&ws, "t1"), "nobody looked");
        ws.set_away(false);
        ws.mark_seen();
        assert!(!unseen(&ws, "t1"));
    }

    #[test]
    fn an_agent_that_starts_waiting_while_the_window_is_away_is_announced() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        let status = |state: &str| CoreEvent::Status {
            terminal: "t2".into(),
            status: Some(Status {
                state: state.into(),
                ..Status::default()
            }),
        };
        assert_eq!(ws.apply(&status("blocked")), [], "the window is in front");
        ws.apply(&status("working"));
        ws.set_away(true);
        assert_eq!(
            ws.apply(&status("blocked")),
            [Effect::Announce("t2".into())]
        );
        assert_eq!(ws.apply(&status("blocked")), [], "already said");
        ws.apply(&status("working"));
        assert_eq!(ws.apply(&status("done")), [Effect::Announce("t2".into())]);
    }

    #[test]
    fn an_agent_done_on_screen_is_seen() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.focus("t1");
        report(&mut ws, "t1", "error");
        assert!(!unseen(&ws, "t1"));
    }

    #[test]
    fn working_again_clears_unseen() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t1");
        report(&mut ws, "t2", "done");
        report(&mut ws, "t2", "working");
        assert!(!unseen(&ws, "t2"));
    }

    #[test]
    fn an_agent_found_done_at_launch_is_seen() {
        let mut ws = Workspace::default();
        let mut done = info("t2", "live");
        done.status = Some(Status {
            state: "done".into(),
            ..Status::default()
        });
        ws.apply(&CoreEvent::Snapshot(vec![info("t1", "live"), done.clone()]));
        assert!(!unseen(&ws, "t2"));
        // A later snapshot that still says done changes nothing.
        ws.apply(&CoreEvent::Snapshot(vec![info("t1", "live"), done]));
        assert!(!unseen(&ws, "t2"));
    }

    #[test]
    fn a_pane_knows_when_its_state_last_changed() {
        let mut ws = Workspace::default();
        // The core's word for when, found at launch: a pane working since an hour ago says so.
        let working = TerminalInfo {
            status: Some(Status {
                state: "working".into(),
                ..Status::default()
            }),
            status_ms: Some(1_000),
            ..info("t1", "live")
        };
        ws.apply(&CoreEvent::Snapshot(vec![working, info("t2", "live")]));
        assert_eq!(ws.pane("t1").unwrap().since, Some(1_000));
        assert_eq!(ws.pane("t2").unwrap().since, None, "never said anything");
        // A change seen live is timed here.
        report(&mut ws, "t1", "done");
        let done = ws.pane("t1").unwrap().since.expect("timed");
        assert!(done > 1_000);
        report(&mut ws, "t1", "done");
        assert_eq!(
            ws.pane("t1").unwrap().since,
            Some(done),
            "same state, same time"
        );
    }

    #[test]
    fn a_pane_knows_its_project_root() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let mut ws = Workspace::default();
        let mut t1 = info("t1", "live");
        t1.cwd = Some(repo.join("src"));
        ws.apply(&CoreEvent::Snapshot(vec![t1]));
        let project = ws.pane("t1").unwrap().project.clone().unwrap();
        assert_eq!(project.checkout, repo);
    }

    #[test]
    fn sidebar_prefs_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.sidebar.toggle("section:working", true);
        ws.save(&path).unwrap();
        assert_eq!(Workspace::load(&path).sidebar, ws.sidebar);
    }

    #[test]
    fn the_sidebar_width_and_fold_are_saved() {
        let (_dir, old) = write(serde_json::json!({"version": 3, "tabs": [], "selected": null}));
        let ws = Workspace::load(&old);
        assert_eq!(ws.sidebar.width(), 272.);
        assert!(!ws.sidebar.collapsed);
        for (stored, shown) in [(-5., 220.), (1e9, 420.)] {
            let (_dir, path) = write(serde_json::json!({
                "version": 3, "tabs": [], "selected": null, "sidebar": {"width": stored}
            }));
            assert_eq!(Workspace::load(&path).sidebar.width(), shown);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let mut ws = Workspace::default();
        ws.sidebar.set_width(300.);
        ws.sidebar.toggle_collapsed();
        ws.save(&path).unwrap();
        let back = Workspace::load(&path).sidebar;
        assert_eq!(back.width(), 300.);
        assert!(back.collapsed);
        ws.sidebar.set_width(272.);
        assert_eq!(ws.sidebar.width, None);
    }

    #[test]
    fn the_appearance_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let ws = Workspace {
            appearance: AppearanceMode::Light,
            ..Workspace::default()
        };
        ws.save(&path).unwrap();
        assert_eq!(Workspace::load(&path).appearance, AppearanceMode::Light);
        assert_eq!(saved_appearance(&path), AppearanceMode::Light);
        let (_dir, old) = write(serde_json::json!({"version": 3, "tabs": [], "selected": null}));
        assert_eq!(Workspace::load(&old).appearance, AppearanceMode::System);
        assert_eq!(saved_appearance(&old), AppearanceMode::System);
        let (_dir, v2) = write(serde_json::json!({"version": 2, "tabs": [], "selected": null}));
        assert_eq!(saved_appearance(&v2), AppearanceMode::System);
        assert_eq!(
            saved_appearance(&dir.path().join("missing.json")),
            AppearanceMode::System
        );
    }

    #[test]
    fn a_section_keeps_only_what_differs_from_its_default() {
        let mut prefs = SidebarPrefs::default();
        assert!(prefs.is_open("folder:/a", true));
        prefs.toggle("folder:/a", true);
        assert!(!prefs.is_open("folder:/a", true));
        prefs.toggle("folder:/a", true);
        assert!(prefs.is_open("folder:/a", true));
        assert!(
            prefs.open.is_empty(),
            "back to its default, nothing to keep"
        );
    }

    #[test]
    fn a_file_without_sidebar_prefs_gets_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        std::fs::write(&path, r#"{"version":3,"tabs":[],"selected":null}"#).unwrap();
        assert_eq!(Workspace::load(&path).sidebar, SidebarPrefs::default());
    }

    #[test]
    fn lost_then_restarted_reattaches() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t2");
        ws.set_view("t1", ViewState::Attached);
        let lost = ws.apply(&CoreEvent::Lost {
            terminal: "t1".into(),
        });
        assert_eq!(lost, [Effect::Detach("t1".into())]);
        assert!(ws.panes[0].live);
        let restarted = ws.apply(&CoreEvent::Restarted(info("t1", "live")));
        assert_eq!(restarted, [Effect::Attach("t1".into())]);
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(sel(&ws), Some("t2"));
    }

    #[test]
    fn snapshot_reattaches_detached_tab() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.set_view("t1", ViewState::Attached);
        ws.apply(&CoreEvent::Lost {
            terminal: "t1".into(),
        });
        assert!(ws.apply(&CoreEvent::Missed).is_empty());
        let effects = ws.apply(&live(&["t1", "t2"]));
        assert_eq!(
            effects,
            [Effect::Attach("t1".into())],
            "t2 never had a view"
        );
    }

    #[test]
    fn snapshot_waits_for_the_new_shell() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.set_view("t1", ViewState::Attached);
        ws.apply(&CoreEvent::Lost {
            terminal: "t1".into(),
        });
        let waiting = TerminalInfo {
            pid: None,
            ..info("t1", "live")
        };
        assert!(ws.apply(&CoreEvent::Snapshot(vec![waiting])).is_empty());
    }

    /// `lost` and `restarted` both fell in a `missed` window: the snapshot alone shows a new
    /// program (another pid), so the dead stream is swapped for a new one.
    #[test]
    fn snapshot_with_a_new_pid_reattaches() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.set_view("t1", ViewState::Attached);
        ws.apply(&CoreEvent::Missed);
        let restarted = TerminalInfo {
            pid: Some(200),
            ..info("t1", "live")
        };
        let effects = ws.apply(&CoreEvent::Snapshot(vec![restarted]));
        assert_eq!(
            effects,
            [Effect::Detach("t1".into()), Effect::Attach("t1".into())]
        );
        assert_eq!(ws.panes[0].view, ViewState::Attached);
    }

    /// Only `lost` fell in the window: the snapshot shows no program yet.
    #[test]
    fn snapshot_without_a_pid_detaches() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.set_view("t1", ViewState::Attached);
        let waiting = TerminalInfo {
            pid: None,
            ..info("t1", "live")
        };
        let effects = ws.apply(&CoreEvent::Snapshot(vec![waiting]));
        assert_eq!(effects, [Effect::Detach("t1".into())]);
        let back = ws.apply(&CoreEvent::Restarted(info("t1", "live")));
        assert_eq!(back, [Effect::Attach("t1".into())]);
    }

    #[test]
    fn same_pid_snapshot_changes_nothing() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.set_view("t1", ViewState::Attached);
        assert!(ws.apply(&live(&["t1"])).is_empty());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sh1ft/ui.json");
        let mut ws = Workspace::default();
        ws.apply(&live(&["t2", "t1"]));
        ws.focus("t1");
        ws.save(&path).unwrap();
        let back = Workspace::load(&path);
        assert_eq!(order(&back), ["t2", "t1"]);
        assert_eq!(sel(&back), Some("t1"));
        assert!(!back.panes[0].live, "unconfirmed until the core says so");
    }

    fn is_key(key: &str) -> bool {
        key.len() == 16 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    #[test]
    fn a_task_keeps_its_key_across_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        let keys: Vec<String> = ws.tabs.iter().map(|t| t.key.clone()).collect();
        assert!(keys.iter().all(|k| is_key(k)), "{keys:?}");
        ws.save(&path).unwrap();
        let back = Workspace::load(&path);
        let after: Vec<String> = back.tabs.iter().map(|t| t.key.clone()).collect();
        assert_eq!(after, keys);
        let found = back.tab_by_key(&keys[1]).unwrap();
        assert_eq!(found.leaves(), ["t2"]);
        assert!(back.tab_by_key("0000000000000000").is_none());
    }

    #[test]
    fn an_old_file_gets_keys() {
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                {"layout": Layout::Leaf("t1".into()), "focused": "t1"},
                {"layout": Layout::Leaf("t2".into()), "focused": "t2"},
                {"layout": Layout::Leaf("t3".into()), "focused": "t3"},
            ],
            "selected": 0,
        }));
        let ws = Workspace::load(&path);
        let keys: HashSet<&str> = ws.tabs.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(ws.tabs.len(), 3);
        assert_eq!(keys.len(), 3, "all distinct");
        assert!(keys.iter().all(|k| is_key(k)));
    }

    #[test]
    fn a_bad_or_repeated_key_is_replaced() {
        let tab = |address: &str, key: &str| {
            serde_json::json!({
                "layout": Layout::Leaf(address.into()), "focused": address, "key": key,
            })
        };
        let good = "0123456789abcdef";
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                tab("t1", good),
                tab("t2", good),
                tab("t3", "0123456789ABCDEF"),
                tab("t4", "0123"),
                tab("t5", "../../etc/passwd"),
                tab("t6", "..00000000000000"),
                tab("t7", "0123456789abcde/"),
            ],
            "selected": 0,
        }));
        let ws = Workspace::load(&path);
        assert_eq!(ws.tabs.len(), 7);
        assert_eq!(ws.tabs[0].key, good, "the first holder keeps it");
        let keys: HashSet<&str> = ws.tabs.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys.len(), 7, "all distinct");
        assert!(keys.iter().all(|k| is_key(k)));
    }

    #[test]
    fn keys_never_repeat_in_one_workspace() {
        let mut ws = Workspace::default();
        let addresses: Vec<String> = (0..100).map(|i| format!("t{i}")).collect();
        let refs: Vec<&str> = addresses.iter().map(String::as_str).collect();
        ws.apply(&live(&refs));
        assert_eq!(ws.tabs.len(), 100);
        let keys: HashSet<&str> = ws.tabs.iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys.len(), 100);
    }

    /// An agent that has run a turn comes back settled after a relaunch; one that never did
    /// still waits for its first prompt.
    #[test]
    fn a_relaunch_remembers_which_agents_have_worked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        let status = |state: &str| {
            Some(Status {
                state: state.into(),
                ..Status::default()
            })
        };
        for state in ["working", "idle"] {
            ws.apply(&CoreEvent::Status {
                terminal: "t1".into(),
                status: status(state),
            });
        }
        ws.apply(&CoreEvent::Status {
            terminal: "t2".into(),
            status: status("idle"),
        });
        ws.save(&path).unwrap();
        let mut back = Workspace::load(&path);
        assert!(back.pane("t1").unwrap().worked);
        assert!(!back.pane("t2").unwrap().worked);
        let idle = |address: &str| TerminalInfo {
            status: status("idle"),
            ..info(address, "live")
        };
        back.apply(&CoreEvent::Snapshot(vec![idle("t1"), idle("t2")]));
        let section = |ws: &Workspace, a: &str| sections::pane_section(ws.pane(a).unwrap());
        assert_eq!(section(&back, "t1"), Some(sections::Section::Settled));
        assert_eq!(section(&back, "t2"), Some(sections::Section::Attention));
    }

    #[test]
    fn broken_file_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        std::fs::write(&path, "{not json").unwrap();
        assert!(Workspace::load(&path).tabs.is_empty());
        assert!(
            Workspace::load(&dir.path().join("missing.json"))
                .tabs
                .is_empty()
        );
    }

    #[test]
    fn keyboard_selection_wraps() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2", "t3"]));
        ws.select_index(2);
        assert_eq!(sel(&ws), Some("t3"));
        ws.select_next();
        assert_eq!(sel(&ws), Some("t1"));
        ws.select_prev();
        assert_eq!(sel(&ws), Some("t3"));
        ws.select_index(8);
        assert_eq!(sel(&ws), Some("t3"), "no ninth tab: unchanged");
    }

    #[test]
    fn title_falls_back_to_program_then_address() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        let tab = &ws.panes[0];
        assert_eq!(display_title(tab, None), "t1");
        let mut with_program = info("t1", "live");
        with_program.foreground = Some(sh1ft_hc::Foreground {
            name: "vim".into(),
            ..Default::default()
        });
        assert_eq!(display_title(tab, Some(&with_program)), "vim");
        with_program.title = "notes.md".into();
        assert_eq!(display_title(tab, Some(&with_program)), "notes.md");
    }

    fn split(dir: Dir, a: &str, b: &str) -> Layout {
        Layout::Split {
            dir,
            ratio: 0.5,
            a: Box::new(Layout::Leaf(a.into())),
            b: Box::new(Layout::Leaf(b.into())),
        }
    }

    fn write(json: serde_json::Value) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        std::fs::write(&path, json.to_string()).unwrap();
        (dir, path)
    }

    #[test]
    fn v1_file_loads_as_single_pane_tabs() {
        let ws = saved(&["t3", "t1"], Some("t1"));
        assert_eq!(ws.tabs.len(), 2);
        assert!(ws.tabs.iter().all(|t| matches!(t.layout, Layout::Leaf(_))));
        assert_eq!(order(&ws), ["t3", "t1"]);
        assert_eq!(sel(&ws), Some("t1"));
    }

    #[test]
    fn round_trip_keeps_layout_focus_and_selection() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t3"]));
        ws.focus("t1");
        ws.split_focused(Dir::Column, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        ws.focus("t3");
        ws.focus("t2");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["version"], 3);
        assert_eq!(json["selected"], 0);
        let back = Workspace::load(&path);
        assert_eq!(back.tabs.len(), 2);
        assert_eq!(back.tabs[0].layout, split(Dir::Column, "t1", "t2"));
        assert_eq!(back.tabs[0].focused, "t2");
        assert_eq!(sel(&back), Some("t2"));
        assert_eq!(back.saved(), ws.saved());
    }

    #[test]
    fn a_version_2_file_loads_its_pins_as_tasks() {
        let (_dir, path) = write(serde_json::json!({
            "version": 2,
            "tabs": [
                {"layout": Layout::Leaf("a".into()), "focused": "a"},
                {"layout": Layout::Leaf("p".into()), "focused": "p"},
            ],
            "selected": 1,
            "sidebar": {"mode": "agents", "open": {"section:settled": true}},
            "pins": [
                {"recipe": {"argv": ["htop"], "cwd": "/x"}, "address": "p"},
                {"recipe": {"argv": ["vim"], "cwd": "/x"}, "address": null},
            ],
        }));
        let ws = Workspace::load(&path);
        assert_eq!(order(&ws), ["a", "p"]);
        assert_eq!(sel(&ws), Some("p"));
        assert!(ws.sidebar.is_open("section:settled", false));
        assert_eq!(ws.saved().version, 3);
    }

    #[test]
    fn a_version_3_file_round_trips() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t2");
        ws.sidebar.toggle("section:working", true);
        ws.awake = crate::awake::Mode::Auto;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        let loaded = Workspace::load(&path);
        assert_eq!(ws.saved(), loaded.saved());
    }

    #[test]
    fn a_newer_file_is_an_empty_workspace() {
        let (_dir, path) = write(serde_json::json!({
            "version": 4,
            "tabs": [{"layout": Layout::Leaf("a".into()), "focused": "a"}],
            "selected": 0,
        }));
        assert_eq!(Workspace::load(&path), Workspace::default());
    }

    #[test]
    fn pending_split_places_the_new_terminal_beside_its_pane() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.split_focused(Dir::Row, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t2"));
        assert_eq!(sel(&ws), Some("t2"), "the new pane takes the focus");
        // The terminal showed up before the reply named it: it moves out of its own tab.
        ws.apply(&CoreEvent::Created(info("t3", "live")));
        assert_eq!(ws.tabs.len(), 2);
        ws.split_focused(Dir::Column, "t3");
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(order(&ws), ["t1", "t2", "t3"]);
        assert_eq!(sel(&ws), Some("t3"));
    }

    /// Review Focus 2: the zoomed pane going resets the zoom.
    #[test]
    fn finished_pane_leaves_the_tree_and_focus_moves() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.split_focused(Dir::Row, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        ws.toggle_zoom();
        assert!(ws.tabs[0].zoomed);
        let effects = ws.apply(&CoreEvent::Finished {
            terminal: "t2".into(),
            exit_code: Some(0),
        });
        assert_eq!(effects, [Effect::Remove("t2".into())]);
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert_eq!(sel(&ws), Some("t1"));
        assert!(!ws.tabs[0].zoomed);
        assert!(ws.pane("t2").is_none());
    }

    #[test]
    fn zoom_needs_two_panes_and_stays_when_another_pane_goes() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.toggle_zoom();
        assert!(!ws.tabs[0].zoomed, "a lone pane has nothing to hide");
        ws.split_focused(Dir::Row, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        ws.split_focused(Dir::Row, "t3");
        ws.apply(&CoreEvent::Created(info("t3", "live")));
        ws.toggle_zoom();
        ws.apply(&CoreEvent::Finished {
            terminal: "t1".into(),
            exit_code: Some(0),
        });
        assert!(ws.tabs[0].zoomed);
        assert_eq!(sel(&ws), Some("t3"));
    }

    #[test]
    fn a_hidden_pane_leaving_a_filled_task_ends_the_fill() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.split_focused(Dir::Row, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        ws.toggle_zoom();
        assert!(ws.tabs[0].zoomed);
        ws.apply(&CoreEvent::Finished {
            terminal: "t1".into(),
            exit_code: Some(0),
        });
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t2".into()));
        assert!(
            !ws.tabs[0].zoomed,
            "the hidden pane exited: nothing left to fill"
        );
    }

    #[test]
    fn a_hidden_pane_moved_out_of_a_filled_task_ends_the_fill() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t3"]));
        let (filled, other) = (ws.tabs[0].id, ws.tabs[1].id);
        ws.select(filled);
        ws.split_focused(Dir::Row, "t2");
        ws.apply(&CoreEvent::Created(info("t2", "live")));
        ws.toggle_zoom();
        assert!(ws.tab_mut(filled).unwrap().zoomed);
        assert!(ws.move_leaf("t1", other));
        let tab = ws.tabs.iter().find(|t| t.id == filled).unwrap();
        assert_eq!(tab.layout, Layout::Leaf("t2".into()));
        assert!(
            !tab.zoomed,
            "the hidden pane moved away: nothing left to fill"
        );
    }

    fn two_tasks() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a", "c"]));
        ws.split_focused(Dir::Row, "b");
        ws.apply(&CoreEvent::Created(info("b", "live")));
        ws.focus("a");
        ws
    }

    #[test]
    fn moving_a_pane_takes_it_out_of_its_task() {
        let mut ws = two_tasks();
        let (one, two) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "a", "b"));
        assert!(ws.move_leaf("b", two));
        assert_eq!(ws.tab_mut(one).unwrap().layout, Layout::Leaf("a".into()));
        let target = ws.tab_mut(two).unwrap();
        assert_eq!(target.layout, split(Dir::Row, "c", "b"));
        assert_eq!(target.focused, "b");
        assert_eq!(ws.selected, Some(two));
        assert!(!ws.move_leaf("b", two), "already there");
        assert!(!ws.move_leaf("zz", two), "unknown pane");
        assert!(!ws.move_leaf("a", 999), "unknown task");
    }

    #[test]
    fn moving_the_last_pane_closes_its_task() {
        let mut ws = two_tasks();
        let one = ws.tabs[0].id;
        assert_eq!(ws.tabs[1].number, 2);
        assert!(ws.move_leaf("c", one));
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.free_number(), 2);
        assert_eq!(ws.selected, Some(one));
        assert_eq!(order(&ws), ["a", "c", "b"]);
    }

    #[test]
    fn moving_a_diff_leaf_moves_with_its_name() {
        let mut ws = two_tasks();
        let two = ws.tabs[1].id;
        assert_eq!(ws.open_diff("b"), Some(true));
        let name = diff_leaf("b");
        assert!(ws.tabs[0].layout.contains(&name));
        assert!(ws.move_leaf(&name, two));
        let target = ws.tab_mut(two).unwrap();
        assert!(target.layout.contains(&name));
        assert_eq!(diff_target(&target.focused), Some("b"));
    }

    #[test]
    fn moving_a_terminal_takes_its_diff_along() {
        let mut ws = two_tasks();
        let (one, two) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(ws.open_diff("b"), Some(true));
        let name = diff_leaf("b");
        assert!(ws.move_leaf("b", two));
        assert_eq!(ws.tab_mut(one).unwrap().layout, Layout::Leaf("a".into()));
        let target = ws.tab_mut(two).unwrap();
        assert_eq!(target.visible(), ["c", "b", name.as_str()]);
        assert_eq!(target.focused, "b");
        // A task holding only the terminal and its diff goes with them.
        let mut ws = two_tasks();
        let (one, two) = (ws.tabs[0].id, ws.tabs[1].id);
        assert_eq!(ws.open_diff("c"), Some(true));
        assert!(ws.move_leaf("c", one));
        assert_eq!(ws.tabs.len(), 1);
        assert!(ws.tab_mut(two).is_none());
        // Right of the focused `a`, its diff right of it.
        assert_eq!(order(&ws), ["a", "c", diff_leaf("c").as_str(), "b"]);
    }

    #[test]
    fn a_split_beside_a_focused_diff_stays_in_its_task() {
        let mut ws = two_tasks();
        assert_eq!(ws.open_diff("b"), Some(true));
        let name = diff_leaf("b");
        assert_eq!(ws.focused_leaf(), Some(name.as_str()));
        assert_eq!(ws.focused_terminal().map(|p| p.address.as_str()), Some("b"));
        ws.split_focused(Dir::Row, "n");
        ws.apply(&CoreEvent::Created(info("n", "live")));
        assert_eq!(ws.tabs.len(), 2, "no new task");
        assert_eq!(ws.tabs[0].visible(), ["a", "b", name.as_str(), "n"]);
        assert_eq!(ws.focused_leaf(), Some("n"));
    }

    #[test]
    fn last_pane_finishing_drops_the_tab_and_selection_moves() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2", "t3"]));
        ws.focus("t2");
        ws.apply(&CoreEvent::Finished {
            terminal: "t2".into(),
            exit_code: Some(0),
        });
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(sel(&ws), Some("t3"), "the next tab");
    }

    #[test]
    fn foreign_terminal_becomes_a_tab() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Created(foreign("t5", "live")));
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.tabs[1].layout, Layout::Leaf("t5".into()));
        assert_eq!(sel(&ws), Some("t1"), "the selection stays");
    }

    #[test]
    fn snapshot_drops_unknown_panes_from_layouts() {
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [{"layout": split(Dir::Row, "t1", "t9"), "focused": "t9"}],
            "selected": 0,
        }));
        let mut ws = Workspace::load(&path);
        assert_eq!(order(&ws), ["t1", "t9"]);
        ws.apply(&live(&["t1"]));
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert_eq!(sel(&ws), Some("t1"));
        assert!(ws.pane("t9").is_none());
    }

    /// After a clean quit the saved terminals are gone: their layout goes, the sidebar and the
    /// awake mode stay.
    #[test]
    fn forget_terminals_keeps_the_preferences() {
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                {"layout": split(Dir::Row, "t1", "t2"), "focused": "t2"},
                {"layout": Layout::Leaf("t3".into()), "focused": "t3"},
            ],
            "selected": 1,
            "sidebar": {"open": {"work": false}},
            "awake": "on",
        }));
        let mut ws = Workspace::load(&path);
        let (sidebar, awake) = (ws.sidebar.clone(), ws.awake);
        ws.forget_terminals();
        assert!(ws.tabs.is_empty() && ws.panes.is_empty());
        assert_eq!(ws.selected, None);
        assert_eq!(ws.sidebar, sidebar);
        assert_eq!(ws.awake, awake);
        assert_eq!(ws.sidebar.open.get("work"), Some(&false));
    }

    /// A hand-edited or corrupt file: a pane in two tabs, a ratio out of range, a focus on no
    /// pane, a selection past the end.
    #[test]
    fn a_hand_edited_file_is_sanitized() {
        let mut bad = split(Dir::Row, "t1", "t2");
        if let Layout::Split { ratio, .. } = &mut bad {
            *ratio = 7.;
        }
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                {"layout": bad, "focused": "zz"},
                {"layout": split(Dir::Column, "t2", "t3"), "focused": "t2"},
                {"layout": Layout::Leaf("t1".into()), "focused": "t1"},
            ],
            "selected": 9,
        }));
        let ws = Workspace::load(&path);
        assert_eq!(order(&ws), ["t1", "t2", "t3"], "each pane in one tab only");
        assert_eq!(ws.tabs.len(), 2);
        let Layout::Split { ratio, .. } = ws.tabs[0].layout else {
            panic!()
        };
        assert!((0.0..=1.0).contains(&ratio));
        assert_eq!(ws.tabs[0].focused, "t1");
        assert_eq!(ws.tabs[1].layout, Layout::Leaf("t3".into()));
        assert_eq!(ws.tabs[1].focused, "t3");
        assert_eq!(sel(&ws), Some("t1"));
    }

    fn numbers(ws: &Workspace) -> Vec<u8> {
        ws.tabs.iter().map(|t| t.number).collect()
    }

    #[test]
    fn numbers_are_the_lowest_free_and_stay() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a", "b", "c"]));
        assert_eq!(numbers(&ws), [1, 2, 3]);
        ws.apply(&CoreEvent::Removed {
            terminal: "b".into(),
        });
        assert_eq!(numbers(&ws), [1, 3], "c keeps its number");
        ws.apply(&CoreEvent::Created(info("d", "live")));
        assert_eq!(numbers(&ws), [1, 3, 2]);
        ws.select_index(1);
        assert_eq!(sel(&ws), Some("d"));
        ws.select_index(2);
        assert_eq!(sel(&ws), Some("c"));
        ws.select_index(4);
        assert_eq!(sel(&ws), Some("c"), "no task 5: unchanged");
    }

    #[test]
    fn a_tenth_task_has_no_number() {
        let mut ws = Workspace::default();
        let names: Vec<String> = (0..10).map(|i| format!("t{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        ws.apply(&live(&names));
        assert_eq!(numbers(&ws), [1, 2, 3, 4, 5, 6, 7, 8, 9, 0]);
        ws.focus("t9");
        for i in 0..12 {
            ws.select_index(i);
            assert_ne!(sel(&ws), Some("t9"), "cmd-{} reached it", i + 1);
        }
    }

    /// a | b, focus on a.
    fn pair() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a"]));
        ws.split_focused(Dir::Row, "b");
        ws.apply(&CoreEvent::Created(info("b", "live")));
        assert_eq!(ws.tabs.len(), 1);
        ws.focus("a");
        ws
    }

    #[test]
    fn a_shelved_terminal_is_not_placed_again() {
        let mut ws = pair();
        ws.focus("b");
        assert!(ws.minimize_focused());
        assert_eq!(ws.shelf_chips(), ["b"]);
        ws.apply(&live(&["a", "b"]));
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("a".into()));
        assert_eq!(ws.tabs[0].shelf[0].leaf, "b");
        assert_eq!(ws.tab_of("b").map(|t| t.id), Some(ws.tabs[0].id));
        assert!(!ws.minimize_focused(), "the last card stays");
    }

    #[test]
    fn a_split_beside_a_shelved_pane_stays_in_its_task() {
        let mut ws = pair();
        ws.focus("b");
        ws.split_focused(Dir::Column, "c");
        assert!(ws.minimize_focused(), "b goes before c shows up");
        ws.apply(&CoreEvent::Created(info("c", "live")));
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.tabs[0].layout, {
            let mut l = Layout::Leaf("a".into());
            l.split("a", Dir::Column, "c");
            l
        });
        assert_eq!(ws.focused_leaf(), Some("c"));
        assert_eq!(ws.shelf_chips(), ["b"]);
    }

    #[test]
    fn a_shelved_terminal_that_ends_leaves_the_shelf() {
        let mut ws = pair();
        ws.focus("b");
        assert!(ws.minimize_focused());
        ws.apply(&live(&["a"]));
        assert_eq!(ws.tabs.len(), 1);
        assert!(ws.tabs[0].shelf.is_empty());
        assert!(ws.pane("b").is_none());
        assert!(ws.shelf_chips().is_empty());
    }

    #[test]
    fn a_waiting_shelved_agent_counts() {
        let mut ws = pair();
        ws.apply(&live(&["a", "b", "c"]));
        ws.focus("b");
        assert!(ws.minimize_focused());
        report(&mut ws, "b", "blocked");
        let tab = ws.tabs[0].clone();
        assert_eq!(
            ws.tab_status(&tab).map(|s| s.state.as_str()),
            Some("blocked")
        );
        ws.focus("c");
        assert_eq!(sections::next_waiting(&ws).as_deref(), Some("b"));
        // Focusing it brings it back.
        ws.focus("b");
        assert_eq!(ws.focused_leaf(), Some("b"));
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "a", "b"));
        assert!(ws.tabs[0].shelf.is_empty());
    }

    #[test]
    fn restore_brings_back_a_shelved_pane_or_a_hidden_one() {
        let mut ws = pair();
        ws.apply(&live(&["a", "b", "c"]));
        ws.focus("a");
        ws.split_focused(Dir::Column, "d");
        ws.apply(&CoreEvent::Created(info("d", "live")));
        // (a / d) | b, focus on d.
        assert!(ws.minimize_focused());
        assert_eq!(ws.focused_leaf(), Some("a"));
        ws.toggle_zoom();
        assert_eq!(ws.shelf_chips(), ["d", "b"], "shelf, then the hidden ones");
        assert!(ws.restore(1));
        assert!(!ws.tabs[0].zoomed);
        assert_eq!(ws.focused_leaf(), Some("b"));
        assert_eq!(ws.shelf_chips(), ["d"]);
        assert!(!ws.restore(1), "nothing there");
        assert!(ws.restore(0));
        assert_eq!(ws.focused_leaf(), Some("d"));
        assert_eq!(ws.tabs[0].layout.leaves(), ["a", "d", "b"]);
    }

    #[test]
    fn shelf_and_numbers_are_saved() {
        let mut ws = pair();
        ws.apply(&live(&["a", "b", "c"]));
        ws.apply(&CoreEvent::Removed {
            terminal: "c".into(),
        });
        ws.apply(&CoreEvent::Created(info("e", "live")));
        ws.apply(&CoreEvent::Created(info("f", "live")));
        assert_eq!(numbers(&ws), [1, 2, 3]);
        ws.focus("b");
        assert!(ws.minimize_focused());
        ws.open_diff("a");
        assert!(ws.minimize_focused(), "a diff pane can be shelved");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        let back = Workspace::load(&path);
        assert_eq!(numbers(&back), [1, 2, 3]);
        assert_eq!(back.tabs[0].layout, Layout::Leaf("a".into()));
        let shelf: Vec<&str> = back.tabs[0].shelf.iter().map(|s| s.leaf.as_str()).collect();
        assert_eq!(shelf, ["b"], "the diff pane is not saved");
        assert!(back.pane("b").is_some());
        assert_eq!(back.saved(), ws.saved());
    }

    #[test]
    fn older_files_get_numbers_in_order() {
        let (_dir, path) = write(serde_json::json!({
            "version": 2,
            "tabs": [
                {"layout": Layout::Leaf("a".into()), "focused": "a"},
                {"layout": Layout::Leaf("b".into()), "focused": "b"},
            ],
            "selected": 0,
        }));
        assert_eq!(numbers(&Workspace::load(&path)), [1, 2]);
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                {"layout": Layout::Leaf("a".into()), "focused": "a", "number": 2},
                {"layout": Layout::Leaf("b".into()), "focused": "b", "number": 2},
                {"layout": Layout::Leaf("c".into()), "focused": "c", "number": 12},
                {"layout": Layout::Leaf("d".into()), "focused": "d", "number": 1},
            ],
            "selected": 0,
        }));
        assert_eq!(
            numbers(&Workspace::load(&path)),
            [2, 3, 4, 1],
            "a duplicate and an out of range number renumbered"
        );
    }

    #[test]
    fn a_pane_in_a_layout_and_a_shelf_stays_in_the_first() {
        let shelved = |leaf: &str, beside: &str| serde_json::json!({"leaf": leaf, "beside": beside, "dir": "row", "after": true});
        let (_dir, path) = write(serde_json::json!({
            "version": 3,
            "tabs": [
                {"layout": Layout::Leaf("a".into()), "focused": "a", "shelf": [shelved("b", "a")]},
                {"layout": Layout::Leaf("b".into()), "focused": "b", "shelf": [shelved("c", "b")]},
            ],
            "selected": 0,
        }));
        let ws = Workspace::load(&path);
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.tabs[1].layout, Layout::Leaf("c".into()), "c comes back");
        assert!(ws.tabs[1].shelf.is_empty());
        assert_eq!(ws.panes.len(), 3);
    }

    /// A workspace with `t1` and `t2` in tabs of their own, the diff of `t1` open beside it.
    fn with_diff() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t1");
        assert_eq!(ws.open_diff("t1"), Some(true));
        ws
    }

    #[test]
    fn second_show_focuses_existing() {
        let mut ws = with_diff();
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "diff:t1"));
        assert_eq!(ws.focused_leaf(), Some("diff:t1"));
        ws.focus("t2");
        assert_eq!(
            ws.open_diff("t1"),
            Some(false),
            "a second open finds the first"
        );
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "diff:t1"));
        assert_eq!(ws.focused_leaf(), Some("diff:t1"));
        assert_eq!(ws.open_diff("t9"), None, "no pane, no diff");
    }

    #[test]
    fn diff_leaf_not_saved() {
        let ws = with_diff();
        let mut plain = Workspace::default();
        plain.apply(&live(&["t1", "t2"]));
        plain.focus("t1");
        for (tab, other) in plain.tabs.iter_mut().zip(&ws.tabs) {
            tab.key.clone_from(&other.key);
        }
        assert_eq!(ws.saved(), plain.saved(), "the diff pane leaves no trace");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        let back = Workspace::load(&path);
        assert_eq!(order(&back), ["t1", "t2"]);
        assert_eq!(back.tabs[0].focused, "t1");
        // Its terminal gone, a diff pane alone in its tab: the tab is not saved either.
        let mut ws = with_diff();
        ws.apply(&CoreEvent::Removed {
            terminal: "t1".into(),
        });
        assert_eq!(order(&ws), ["diff:t1", "t2"]);
        let saved = serde_json::to_value(ws.saved()).unwrap();
        assert_eq!(saved["tabs"].as_array().unwrap().len(), 1, "{saved}");
        assert_eq!(saved["selected"], 0, "{saved}");
    }

    #[test]
    fn a_saved_tab_left_with_its_diff_pane_brings_back_its_own_pane_not_a_child() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.open_diff("t1"), Some(true));
        ws.focus("t1");
        assert!(ws.minimize_focused());
        assert_eq!(shelf(&ws, 0), ["t2", "t1"]);
        assert_eq!(order(&ws), ["diff:t1"]);
        let saved = &ws.saved().tabs[0];
        assert_eq!(saved.layout, Layout::Leaf("t1".into()));
        assert_eq!(
            saved
                .shelf
                .iter()
                .map(|s| s.leaf.as_str())
                .collect::<Vec<_>>(),
            ["t2"]
        );
    }

    #[test]
    fn diff_leaf_skipped_by_pane_lookup() {
        let mut ws = with_diff();
        assert_eq!(ws.focused_pane(), None, "a diff pane is no terminal");
        assert_eq!(ws.focused_address(), None);
        let tab = ws.selected_tab().unwrap();
        assert_eq!(ws.tab_pane(tab).map(|p| p.address.as_str()), Some("t1"));
        // A new snapshot keeps the diff pane and makes no terminal of it.
        ws.apply(&live(&["t1", "t2"]));
        assert_eq!(order(&ws), ["t1", "diff:t1", "t2"]);
        assert!(ws.pane("diff:t1").is_none());
        assert_eq!(ws.panes.len(), 2);
        report(&mut ws, "t1", "done");
        let agents: Vec<&str> = sections::agent_sections(&ws)
            .into_iter()
            .flat_map(|(_, panes)| panes)
            .map(|p| p.address.as_str())
            .collect();
        assert_eq!(agents, ["t1"]);
        // Its terminal gone, the diff pane stays and still names it; closing it drops the tab.
        ws.apply(&CoreEvent::Removed {
            terminal: "t1".into(),
        });
        assert_eq!(ws.focused_leaf(), Some("diff:t1"));
        assert_eq!(ws.tab_pane(ws.selected_tab().unwrap()), None);
        ws.close_leaf("diff:t1");
        assert_eq!(order(&ws), ["t2"]);
        assert_eq!(sel(&ws), Some("t2"));
    }

    /// `with_diff`'s workspace, `t1`'s task showing its browser right of `t1`, `t1` focused.
    fn with_browser() -> (Workspace, String) {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t1");
        let key = ws.tabs[0].key.clone();
        assert_eq!(ws.open_browser(&key, "t1", false), Some(true));
        (ws, browser_leaf(&key))
    }

    #[test]
    fn a_browser_opens_beside_its_caller_without_the_focus() {
        let (mut ws, leaf) = with_browser();
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", &leaf));
        assert_eq!(ws.focused_leaf(), Some("t1"), "the caller keeps the focus");
        let key = ws.tabs[0].key.clone();
        assert_eq!(ws.open_browser(&key, "t1", true), Some(false), "found");
        assert_eq!(
            ws.focused_leaf(),
            Some(leaf.as_str()),
            "and focused when asked"
        );
        assert_eq!(ws.open_browser("no-such-task", "t1", false), None);
    }

    #[test]
    fn browser_leaf_not_saved() {
        let (mut ws, leaf) = with_browser();
        let mut plain = Workspace::default();
        plain.apply(&live(&["t1", "t2"]));
        plain.focus("t1");
        for (tab, other) in plain.tabs.iter_mut().zip(&ws.tabs) {
            tab.key.clone_from(&other.key);
        }
        assert_eq!(
            ws.saved(),
            plain.saved(),
            "the browser pane leaves no trace"
        );
        // Focused, or on the shelf, it is not saved either.
        ws.focus(&leaf);
        assert_eq!(ws.saved().tabs[0].focused, "t1");
        assert!(ws.minimize_focused());
        assert_eq!(shelf(&ws, 0), [leaf.as_str()]);
        assert_eq!(ws.saved(), plain.saved());
    }

    #[test]
    fn a_task_whose_last_terminal_ends_closes_with_its_browser_pane() {
        let (mut ws, leaf) = with_browser();
        ws.apply(&CoreEvent::Removed {
            terminal: "t1".into(),
        });
        assert_eq!(order(&ws), ["t2"], "no task left with only its browser");
        assert_eq!(sel(&ws), Some("t2"));
        // On the shelf, with a diff pane beside it: the task closes too.
        assert!(ws.tabs.iter().all(|t| !t.holds(&leaf)));
        let (mut ws, leaf) = with_browser();
        assert_eq!(ws.open_diff("t1"), Some(true));
        ws.focus(&leaf);
        assert!(ws.minimize_focused());
        assert_eq!(shelf(&ws, 0), [leaf.as_str()]);
        ws.apply(&CoreEvent::Removed {
            terminal: "t1".into(),
        });
        assert_eq!(order(&ws), ["t2"]);
        assert!(ws.tabs.iter().all(|t| !t.holds(&leaf)));
        // A diff pane alone still stays: it shows what its terminal left.
        let mut ws = with_diff();
        ws.apply(&CoreEvent::Removed {
            terminal: "t1".into(),
        });
        assert_eq!(order(&ws), ["diff:t1", "t2"]);
    }

    #[test]
    fn browser_leaf_skipped_by_pane_lookup() {
        let (mut ws, leaf) = with_browser();
        ws.focus(&leaf);
        assert_eq!(ws.focused_pane(), None, "a browser pane is no terminal");
        assert_eq!(ws.focused_address(), None);
        let tab = ws.selected_tab().unwrap();
        assert_eq!(ws.tab_pane(tab).map(|p| p.address.as_str()), Some("t1"));
        ws.apply(&live(&["t1", "t2"]));
        assert_eq!(order(&ws), ["t1", leaf.as_str(), "t2"]);
        assert!(ws.pane(&leaf).is_none());
        assert_eq!(ws.panes.len(), 2);
        // It never moves to another task: its browser is its task's.
        let other = ws.tabs[1].id;
        assert!(!ws.move_leaf(&leaf, other));
        assert_eq!(order(&ws), ["t1", leaf.as_str(), "t2"]);
        ws.close_leaf(&leaf);
        assert_eq!(order(&ws), ["t1", "t2"]);
    }

    #[test]
    fn next_waiting_brings_a_shelved_agent_back() {
        let mut ws = two_tasks();
        let (one, two) = (ws.tabs[0].id, ws.tabs[1].id);
        ws.focus("b");
        assert!(ws.minimize_focused());
        report(&mut ws, "b", "blocked");
        ws.select(two);
        let next = sections::next_waiting(&ws).unwrap();
        assert_eq!(next, "b");
        ws.focus(&next);
        assert_eq!(ws.selected, Some(one));
        assert_eq!(ws.focused_leaf(), Some("b"));
        let tab = ws.selected_tab().unwrap();
        assert!(tab.shelf.is_empty());
        assert_eq!(tab.layout, split(Dir::Row, "a", "b"));
    }

    #[test]
    fn focus_ends_the_fill_that_hides_the_pane() {
        let mut ws = two_tasks();
        let one = ws.tabs[0].id;
        ws.toggle_zoom();
        assert_eq!(ws.shelf_chips(), ["b"]);
        ws.select(ws.tabs[1].id);
        ws.focus("b");
        assert_eq!(ws.selected, Some(one));
        assert_eq!(ws.focused_leaf(), Some("b"));
        assert!(!ws.selected_tab().unwrap().zoomed);
        assert!(ws.shelf_chips().is_empty());
        ws.focus("b");
        assert_eq!(
            ws.focused_leaf(),
            Some("b"),
            "a visible pane only takes the focus"
        );
    }

    #[test]
    fn focusing_an_unknown_leaf_changes_nothing() {
        let mut ws = two_tasks();
        let before = ws.saved();
        ws.focus("zz");
        assert_eq!(ws.saved(), before);
    }

    const AREA: Rect = Rect {
        x: 0.,
        y: 0.,
        w: 1000.,
        h: 600.,
    };

    /// One task: a | b | c, the last two in their own split.
    fn row_of_three() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a"]));
        ws.tabs[0].layout = Layout::Split {
            dir: Dir::Row,
            ratio: 0.5,
            a: Box::new(Layout::Leaf("a".into())),
            b: Box::new(split(Dir::Row, "b", "c")),
        };
        ws
    }

    /// A terminal sh1ft started with `parent`, ending with it as the core's default says.
    fn child(address: &str, parent: &str) -> TerminalInfo {
        TerminalInfo {
            parent: Some(parent.into()),
            die_with_parent: true,
            ..info(address, "live")
        }
    }

    /// A child started with `outlive_parent`.
    fn outliving(address: &str, parent: &str) -> TerminalInfo {
        TerminalInfo {
            die_with_parent: false,
            ..child(address, parent)
        }
    }

    fn created(ws: &mut Workspace, address: &str, parent: &str) -> Vec<Effect> {
        ws.apply(&CoreEvent::Created(child(address, parent)))
    }

    fn finished(ws: &mut Workspace, address: &str, exit_code: Option<i32>) -> Vec<Effect> {
        ws.apply(&CoreEvent::Finished {
            terminal: address.into(),
            exit_code,
        })
    }

    fn children(ws: &Workspace, tab: u64) -> Vec<&str> {
        ws.children_of(tab)
            .into_iter()
            .map(|p| p.address.as_str())
            .collect()
    }

    /// t1 | t5 in one task, t1 on its shelf.
    fn shelved_parent() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.split_focused(Dir::Row, "t5");
        ws.apply(&CoreEvent::Created(info("t5", "live")));
        ws.focus("t1");
        assert!(ws.minimize_focused());
        ws
    }

    #[test]
    fn move_beside_puts_the_leaf_on_that_side() {
        let sides = [
            (Direction::Right, split(Dir::Row, "c", "a")),
            (Direction::Left, split(Dir::Row, "a", "c")),
            (Direction::Down, split(Dir::Column, "c", "a")),
            (Direction::Up, split(Dir::Column, "a", "c")),
        ];
        for (side, around_c) in sides {
            let mut ws = row_of_three();
            assert!(ws.move_beside("a", "c", side), "{side:?}");
            let tab = &ws.tabs[0];
            let want = Layout::Split {
                dir: Dir::Row,
                ratio: 0.5,
                a: Box::new(Layout::Leaf("b".into())),
                b: Box::new(around_c),
            };
            assert_eq!(tab.layout, want, "{side:?}");
            assert_eq!(tab.focused, "a");
        }
    }

    #[test]
    fn moving_a_pane_beside_itself_does_nothing() {
        let mut ws = row_of_three();
        let before = ws.tabs[0].layout.clone();
        assert!(!ws.move_beside("a", "a", Direction::Right));
        assert_eq!(ws.tabs[0].layout, before);
    }

    #[test]
    fn moving_beside_the_only_sibling_keeps_both() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a"]));
        ws.tabs[0].layout = split(Dir::Row, "a", "b");
        assert!(ws.move_beside("a", "b", Direction::Down));
        assert_eq!(ws.tabs[0].layout, split(Dir::Column, "b", "a"));
    }

    #[test]
    fn move_leaf_to_brings_its_diff_and_unzooms() {
        let mut ws = two_tasks();
        let two = ws.tabs[1].id;
        assert_eq!(ws.open_diff("b"), Some(true));
        let name = diff_leaf("b");
        ws.tab_mut(two).unwrap().zoomed = true;
        assert!(ws.move_leaf_to("b", "c", Direction::Left));
        let target = ws.tab_mut(two).unwrap();
        // Left of `c`, its diff further left.
        assert_eq!(target.visible(), [name.as_str(), "b", "c"]);
        assert_eq!(target.focused, "b");
        assert!(!target.zoomed);
        assert_eq!(ws.selected, Some(two));
    }

    #[test]
    fn a_move_to_a_gone_leaf_does_nothing() {
        let mut ws = two_tasks();
        let before = order(&ws)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert!(!ws.move_leaf_to("b", "zz", Direction::Right));
        assert!(!ws.move_leaf_to("zz", "c", Direction::Right));
        assert!(!ws.move_leaf_to("b", "a", Direction::Right), "same task");
        assert!(!ws.move_beside("a", "zz", Direction::Right));
        assert!(!ws.move_beside("a", "c", Direction::Right), "another task");
        assert_eq!(order(&ws), before);
    }

    #[test]
    fn move_focused_swaps_with_the_neighbor() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a"]));
        ws.tabs[0].layout = split(Dir::Row, "a", "b");
        ws.tabs[0].focused = "a".into();
        assert!(ws.move_focused(Direction::Right, AREA));
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "b", "a"));
        assert_eq!(ws.tabs[0].focused, "a");
        assert!(
            !ws.move_focused(Direction::Right, AREA),
            "nothing right of it"
        );
        ws.tabs[0].zoomed = true;
        assert!(!ws.move_focused(Direction::Left, AREA), "not while filled");
    }

    /// The leaves of a task's shelf, in the order they went.
    fn shelf(ws: &Workspace, i: usize) -> Vec<&str> {
        ws.tabs[i].shelf.iter().map(|s| s.leaf.as_str()).collect()
    }

    /// A child command started from `parent`, running `program`.
    fn command(address: &str, parent: &str, program: &str) -> TerminalInfo {
        TerminalInfo {
            argv: vec![program.into()],
            ..child(address, parent)
        }
    }

    /// A child agent started from `parent`, reporting `state`.
    fn agent(address: &str, parent: &str, state: &str) -> TerminalInfo {
        TerminalInfo {
            status: Some(Status {
                state: state.into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..child(address, parent)
        }
    }

    #[test]
    fn a_child_lands_on_its_parent_task_shelf() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        let second = ws.tabs[1].id;
        ws.select(second);
        assert!(created(&mut ws, "t2", "t1").is_empty());
        assert_eq!(ws.tabs.len(), 2);
        let task = ws.tabs[0].id;
        assert_eq!(ws.task_of_child("t2"), Some(task));
        assert_eq!(ws.task_of_child("t1"), None, "no parent");
        assert_eq!(children(&ws, task), ["t2"]);
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert_eq!(shelf(&ws, 0), ["t2"], "minimized, never in the tree");
        assert_eq!(ws.tabs[0].focused, "t1", "never focused");
        assert_eq!(ws.selected, Some(second), "never selected");
        assert_eq!(ws.tabs[0].shelf[0].beside.as_deref(), Some("t1"));
        // Its chip brings it back beside its parent.
        ws.select(task);
        assert_eq!(ws.shelf_chips(), ["t2"]);
        assert!(ws.restore(0));
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t2"));
        assert_eq!(sel(&ws), Some("t2"));
    }

    #[test]
    fn a_grandchild_belongs_to_the_same_task() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        created(&mut ws, "t3", "t2");
        assert_eq!(ws.tabs.len(), 1);
        let task = ws.tabs[0].id;
        assert_eq!(ws.task_of_child("t3"), Some(task));
        assert_eq!(children(&ws, task), ["t2", "t3"]);
        assert_eq!(shelf(&ws, 0), ["t2", "t3"]);
    }

    #[test]
    fn a_relaunch_puts_children_back_on_their_task_shelf() {
        let mut ws = saved(&["t1"], Some("t1"));
        let effects = ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            child("t2", "t1"),
        ]));
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.task_of_child("t2"), Some(ws.tabs[0].id));
        assert_eq!(shelf(&ws, 0), ["t2"]);
        // Listed before its parent, it still waits for it.
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            child("t2", "t1"),
            info("t1", "live"),
        ]));
        assert_eq!(order(&ws), ["t1"]);
        assert_eq!(shelf(&ws, 0), ["t2"]);
        assert_eq!(ws.task_of_child("t2"), Some(ws.tabs[0].id));
    }

    #[test]
    fn a_child_keeps_its_place_across_a_resync() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        created(&mut ws, "t3", "t1");
        ws.focus("t3");
        let before = ws.tabs[0].clone();
        ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            child("t2", "t1"),
            child("t3", "t1"),
        ]));
        assert_eq!(
            ws.tabs[0], before,
            "the open one stays open, the shelved one shelved"
        );
    }

    #[test]
    fn a_failed_child_the_window_never_saw_comes_back_as_a_chip() {
        let mut ws = saved(&["t1"], Some("t1"));
        let mut failed = child("t2", "t1");
        failed.state = "finished".into();
        failed.exit_code = Some(1);
        let mut fine = child("t3", "t1");
        fine.state = "finished".into();
        fine.exit_code = Some(0);
        let effects = ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            failed.clone(),
            fine.clone(),
        ]));
        assert!(effects.is_empty(), "{effects:?}");
        let pane = ws.pane("t2").unwrap();
        assert!(pane.finished);
        assert_eq!(pane.exit_code, Some(1));
        assert_eq!(children(&ws, ws.tabs[0].id), ["t2", "t3"], "both readable");
        assert_eq!(
            shelf(&ws, 0),
            ["t2"],
            "only the failure waits for the owner"
        );
        // Its parent gone, nothing holds it: it goes.
        let mut effects = ws.apply(&CoreEvent::Snapshot(vec![failed, fine]));
        effects.sort_by_key(|e| format!("{e:?}"));
        assert_eq!(
            effects,
            [Effect::Remove("t2".into()), Effect::Remove("t3".into())]
        );
        assert!(ws.panes.is_empty());
        assert!(ws.tabs.is_empty());
    }

    #[test]
    fn a_child_on_a_shelved_parent_stays_in_the_task() {
        let mut ws = shelved_parent();
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.task_of_child("t2"), Some(ws.tabs[0].id));
        assert_eq!(shelf(&ws, 0), ["t1", "t2"]);
    }

    #[test]
    fn a_failed_command_stays_until_its_task_goes() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Created(command("t2", "t1", "cargo")));
        ws.apply(&CoreEvent::Created(command("t3", "t1", "pnpm")));
        ws.focus("t3");
        ws.focus("t1");
        assert!(finished(&mut ws, "t2", Some(1)).is_empty());
        assert!(finished(&mut ws, "t3", Some(2)).is_empty());
        let pane = ws.pane("t2").unwrap();
        assert!(pane.finished);
        assert!(pane.failed_command());
        assert_eq!(shelf(&ws, 0), ["t2"], "a failed chip stays");
        assert_eq!(
            ws.tabs[0].layout,
            split(Dir::Row, "t1", "t3"),
            "a failed pane stays open"
        );
        assert_eq!(children(&ws, ws.tabs[0].id), ["t2", "t3"]);
        let effects = finished(&mut ws, "t1", Some(0));
        assert!(ws.tabs.is_empty());
        assert_eq!(
            effects,
            [
                Effect::Remove("t1".into()),
                Effect::Remove("t2".into()),
                Effect::Remove("t3".into())
            ]
        );
        assert!(ws.panes.is_empty());
    }

    #[test]
    fn a_child_that_ended_well_leaves_its_task_and_stays_readable() {
        // Exit 0, stopped by a signal, an agent whatever its code: none is a failure.
        let ends = [
            (command("t2", "t1", "cargo"), Some(0)),
            (command("t2", "t1", "vite"), None),
            (agent("t2", "t1", "working"), Some(1)),
        ];
        for (info, exit_code) in ends {
            for open in [false, true] {
                let mut ws = Workspace::default();
                ws.apply(&live(&["t1"]));
                ws.apply(&CoreEvent::Created(info.clone()));
                if open {
                    ws.focus("t2");
                }
                assert!(finished(&mut ws, "t2", exit_code).is_empty());
                assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()), "{open}");
                assert!(ws.tabs[0].shelf.is_empty(), "{open}");
                assert_eq!(ws.tabs[0].focused, "t1");
                assert!(!ws.pane("t2").unwrap().failed_command());
                assert_eq!(children(&ws, ws.tabs[0].id), ["t2"], "still readable");
                ws.apply(&CoreEvent::Removed {
                    terminal: "t2".into(),
                });
                assert!(ws.pane("t2").is_none(), "removed drops it");
                assert!(children(&ws, ws.tabs[0].id).is_empty());
            }
        }
    }

    #[test]
    fn an_orphan_that_outlives_its_parent_becomes_a_task() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Created(outliving("t2", "t1")));
        created(&mut ws, "t3", "t2");
        let effects = finished(&mut ws, "t1", Some(0));
        assert_eq!(effects, [Effect::Remove("t1".into())]);
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t2".into()));
        assert_eq!(
            ws.task_of_child("t3"),
            Some(ws.tabs[0].id),
            "its own child follows"
        );
        assert_eq!(shelf(&ws, 0), ["t3"]);
    }

    #[test]
    fn an_orphan_that_dies_with_its_parent_gets_no_task() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        let effects = finished(&mut ws, "t1", Some(0));
        assert_eq!(effects, [Effect::Remove("t1".into())]);
        assert!(ws.tabs.is_empty(), "about to end with its parent");
        assert!(ws.pane("t2").is_some());
        // The core ends it: it goes like a finished orphan.
        let effects = finished(&mut ws, "t2", None);
        assert_eq!(effects, [Effect::Remove("t2".into())]);
        assert!(ws.panes.is_empty());
    }

    #[test]
    fn focusing_a_shelved_child_brings_it_beside_its_parent() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        created(&mut ws, "t2", "t1");
        let task = ws.tabs[0].id;
        ws.select(ws.tabs[1].id);
        ws.focus("t2");
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t2"));
        assert_eq!(sel(&ws), Some("t2"));
        assert_eq!(ws.selected, Some(task));
        assert!(ws.tabs[0].shelf.is_empty());
        // One that ended well has nothing left to show.
        created(&mut ws, "t4", "t1");
        finished(&mut ws, "t4", Some(0));
        let before = ws.saved();
        ws.focus("t4");
        assert_eq!(ws.saved(), before);
    }

    #[test]
    fn a_pane_child_expands_without_the_selection_or_the_focus() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t3"]));
        let second = ws.tabs[1].id;
        ws.select(second);
        created(&mut ws, "t2", "t1");
        assert!(ws.expand_child("t2"));
        assert_eq!(ws.selected, Some(second));
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t2"));
        assert_eq!(ws.tabs[0].focused, "t1", "the focus stays");
        assert!(ws.tabs[0].shelf.is_empty());
        assert!(!ws.expand_child("t2"), "already open");
        assert!(!ws.expand_child("t1"), "no child");
        assert!(!ws.expand_child("t9"), "unknown");
    }

    #[test]
    fn a_child_of_a_shelved_parent_opens_beside_the_focused_pane() {
        let mut ws = shelved_parent();
        created(&mut ws, "t2", "t1");
        ws.focus("t2");
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t5", "t2"));
        assert_eq!(sel(&ws), Some("t2"));
        assert_eq!(ws.shelf_chips(), ["t1"]);
    }

    #[test]
    fn an_expected_child_lands_beside_its_parent_without_the_selection() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t3"]));
        let second = ws.tabs[1].id;
        ws.select(second);
        ws.expect_child_pane("t2", "t1");
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t2"));
        assert_eq!(ws.selected, Some(second));
        // The terminal showed up before the reply named it: off its shelf, beside its parent.
        created(&mut ws, "t4", "t3");
        ws.select(ws.tabs[0].id);
        ws.expect_child_pane("t4", "t3");
        assert_eq!(ws.tabs[1].layout, split(Dir::Row, "t3", "t4"));
        assert!(ws.tabs[1].shelf.is_empty());
        assert_eq!(ws.selected, Some(ws.tabs[0].id));
    }

    #[test]
    fn an_orphan_made_a_task_after_the_last_one_went_is_selected() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Created(outliving("t2", "t1")));
        finished(&mut ws, "t1", Some(0));
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(ws.selected, Some(ws.tabs[0].id));
        assert_eq!(sel(&ws), Some("t2"));
    }

    #[test]
    fn a_child_is_a_child_shelved_or_open() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        assert!(ws.is_child("t2"), "shelved");
        ws.focus("t2");
        assert!(ws.is_child("t2"), "open");
        assert!(!ws.is_child("t1"));
        assert!(!ws.is_child("t9"));
        assert_eq!(
            ws.open_children(&ws.tabs[0])
                .iter()
                .map(|p| p.address.as_str())
                .collect::<Vec<_>>(),
            ["t2"]
        );
    }

    #[test]
    fn a_finished_child_lets_its_view_go_unless_it_failed() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        ws.apply(&CoreEvent::Created(command("t3", "t1", "cargo")));
        for address in ["t2", "t3"] {
            ws.set_view(address, ViewState::Attached);
        }
        assert!(ws.runs("t2"));
        finished(&mut ws, "t2", Some(0));
        finished(&mut ws, "t3", Some(101));
        assert_eq!(ws.pane("t2").unwrap().view, ViewState::None);
        assert!(!ws.runs("t2"), "its view, watch and token go");
        assert!(!ws.runs("t3"), "no token for a finished one");
        assert_eq!(
            ws.pane("t3").unwrap().view,
            ViewState::Attached,
            "a failure keeps its last screen"
        );
        assert!(ws.shows("t3"));
        assert!(!ws.shows("t2"));
        assert!(ws.shows("t1"));
        assert!(!ws.runs("t9"));
        assert!(ws.runs("t1"));
    }

    #[test]
    fn closing_a_live_child_takes_it_out_for_good() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        created(&mut ws, "t3", "t1");
        ws.focus("t3");
        assert!(ws.close_child("t2"), "from the shelf");
        assert!(ws.close_child("t3"), "from the tree");
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert!(ws.tabs[0].shelf.is_empty());
        assert_eq!(sel(&ws), Some("t1"));
        assert!(!ws.close_child("t1"), "no child");
        assert!(!ws.close_child("t9"), "unknown");
        // Until the kill lands, nothing puts it back: no event, no resync.
        report(&mut ws, "t2", "working");
        ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            child("t2", "t1"),
            command("t3", "t1", "cargo"),
        ]));
        assert!(ws.tabs[0].shelf.is_empty());
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        // Killed, even a failure stays out; the record stays readable.
        finished(&mut ws, "t3", Some(143));
        assert!(ws.tabs[0].shelf.is_empty());
        assert_eq!(children(&ws, ws.tabs[0].id), ["t2", "t3"]);
    }

    /// t1 minimized, t3 a `--pane` child alone in the tree, t2 a child on the shelf before t1.
    fn parent_shelved_behind_a_child() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.expect_child_pane("t3", "t1");
        created(&mut ws, "t3", "t1");
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.tabs[0].layout, split(Dir::Row, "t1", "t3"));
        ws.focus("t1");
        assert!(ws.minimize_focused());
        assert_eq!(shelf(&ws, 0), ["t2", "t1"]);
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t3".into()));
        ws
    }

    #[test]
    fn a_child_leaving_the_tree_brings_back_its_parent_not_a_sibling() {
        let mut ws = parent_shelved_behind_a_child();
        finished(&mut ws, "t3", Some(0));
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert_eq!(ws.tabs[0].focused, "t1");
        assert_eq!(shelf(&ws, 0), ["t2"], "the child stays minimized");
    }

    #[test]
    fn closing_the_last_pane_of_the_tree_brings_back_the_parent() {
        let mut ws = parent_shelved_behind_a_child();
        assert!(ws.close_child("t3"));
        assert_eq!(ws.tabs[0].layout, Layout::Leaf("t1".into()));
        assert_eq!(shelf(&ws, 0), ["t2"]);
    }

    #[test]
    fn with_only_children_left_the_one_nearest_the_task_comes_back() {
        // t2, a child of t1, moved to t5's task; its child t3 and grandchild t4 follow it there.
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        created(&mut ws, "t2", "t1");
        ws.focus("t2");
        let other = ws.tabs[1].id;
        assert!(ws.move_leaf("t2", other));
        created(&mut ws, "t3", "t2");
        created(&mut ws, "t4", "t3");
        assert_eq!(ws.task_of_child("t4"), Some(other));
        ws.focus("t3");
        ws.focus("t4");
        for leaf in ["t4", "t3", "t2"] {
            ws.focus(leaf);
            assert!(ws.minimize_focused(), "{leaf}");
        }
        assert_eq!(shelf(&ws, 1), ["t4", "t3", "t2"]);
        assert_eq!(ws.tabs[1].layout, Layout::Leaf("t5".into()));
        finished(&mut ws, "t5", Some(0));
        assert_eq!(
            ws.tabs[1].layout,
            Layout::Leaf("t2".into()),
            "nearest the task"
        );
        assert_eq!(shelf(&ws, 1), ["t4", "t3"]);
    }

    #[test]
    fn closing_a_failed_child_dismisses_its_chip() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Created(command("t2", "t1", "cargo")));
        finished(&mut ws, "t2", Some(1));
        assert_eq!(shelf(&ws, 0), ["t2"]);
        assert!(ws.close_child("t2"));
        assert!(ws.tabs[0].shelf.is_empty());
        let mut record = command("t2", "t1", "cargo");
        record.state = "finished".into();
        record.exit_code = Some(1);
        ws.apply(&CoreEvent::Snapshot(vec![info("t1", "live"), record]));
        assert!(
            ws.tabs[0].shelf.is_empty(),
            "a resync does not bring it back"
        );
        assert_eq!(
            children(&ws, ws.tabs[0].id),
            ["t2"],
            "the parent still reads it"
        );
    }

    #[test]
    fn is_descendant_follows_the_chain() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        created(&mut ws, "t2", "t1");
        created(&mut ws, "t3", "t2");
        assert!(ws.is_descendant("t1", "t3"));
        assert!(ws.is_descendant("t2", "t3"));
        assert!(!ws.is_descendant("t3", "t1"));
        assert!(!ws.is_descendant("t2", "t9"));
        assert!(!ws.is_descendant("t1", "t1"));
        // A loop of parents ends.
        ws.apply(&CoreEvent::Snapshot(vec![
            outliving("t7", "t8"),
            outliving("t8", "t7"),
        ]));
        assert_eq!(ws.tabs.len(), 1);
        assert!(ws.is_descendant("t7", "t8"));
        assert!(!ws.is_descendant("t8", "t8"));
    }

    #[test]
    fn a_child_pane_opens_beside_its_nearest_placed_ancestor() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        ws.select(ws.tabs[1].id);
        let before = ws.selected;
        created(&mut ws, "t2", "t1");
        // t2 is on the shelf: its own child opens beside t1, the task's pane in the tree.
        ws.expect_child_pane("t3", "t2");
        created(&mut ws, "t3", "t2");
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t3"]);
        assert_eq!(ws.selected, before, "the selection stays");
        // A parent no task holds, near or far: no split waits for its child.
        ws.expect_child_pane("t9", "t8");
        assert!(ws.pending.is_empty());
    }

    #[test]
    fn a_started_child_resolves_before_its_created_event() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        ws.select(ws.tabs[1].id);
        // `child.run --pane`: the split waits, then the run's own record is applied.
        ws.expect_child_pane("t2", "t1");
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.resolve_child("t1", "t2"), Ok("t2".into()));
        let before = ws.clone();
        // The core's `created` event for it comes after.
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.panes.iter().filter(|p| p.address == "t2").count(), 1);
        assert_eq!(ws, before, "one pane, in the same place");
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t2"]);
    }

    #[test]
    fn a_removed_child_does_not_come_back_from_its_run_record() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        assert!(ws.is_unseen_start("t2"));
        // An `--rm` child: created, finished and removed before the run's answer.
        created(&mut ws, "t2", "t1");
        assert!(!ws.is_unseen_start("t2"), "known");
        finished(&mut ws, "t2", Some(0));
        ws.apply(&CoreEvent::Removed {
            terminal: "t2".into(),
        });
        assert!(ws.pane("t2").is_none());
        assert!(!ws.is_unseen_start("t2"), "removed");
        // The window's guard skips the run's record, and no split waits for it.
        assert!(!ws.child_started("t2", "t1", true, ws.snapshots()));
        assert!(ws.pending.is_empty());
        assert!(ws.pane("t2").is_none());
    }

    #[test]
    fn a_new_connection_forgets_the_removed_addresses() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.apply(&CoreEvent::Removed {
            terminal: "t2".into(),
        });
        assert!(!ws.child_started("t2", "t1", false, ws.snapshots()));
        // The same core's resync (`missed`): it still never reuses t2.
        ws.apply(&live(&["t1"]));
        assert!(!ws.child_started("t2", "t1", false, ws.snapshots()));
        // A new connection, maybe a new core counting from t1 again.
        ws.forget_removed();
        ws.apply(&live(&["t1"]));
        assert!(ws.child_started("t2", "t1", false, ws.snapshots()));
        created(&mut ws, "t2", "t1");
        assert!(ws.pane("t2").is_some());
    }

    #[test]
    fn a_snapshot_since_the_start_makes_the_run_record_stale() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        let then = ws.snapshots();
        // A resync while the run was on its way, without t2 (gone, its removal lost).
        ws.apply(&live(&["t1"]));
        assert!(!ws.child_started("t2", "t1", true, then));
        assert!(ws.pending.is_empty());
        assert!(ws.pane("t2").is_none());
        // One the snapshot holds still opens with `pane`.
        let then = ws.snapshots();
        ws.apply(&CoreEvent::Snapshot(vec![
            info("t1", "live"),
            child("t3", "t1"),
        ]));
        assert!(!ws.child_started("t3", "t1", true, then));
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t3"]);
    }

    #[test]
    fn a_pane_child_whose_event_came_first_opens_beside_its_parent() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        ws.select(ws.tabs[1].id);
        let before = ws.selected;
        // The core's `created` beat the run's answer: t2 waits on t1's task shelf.
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1"]);
        assert!(
            !ws.child_started("t2", "t1", true, ws.snapshots()),
            "nothing to apply"
        );
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t2"]);
        assert_eq!(ws.selected, before, "the selection stays");
        assert!(ws.pending.is_empty());
    }

    #[test]
    fn a_pane_child_never_takes_the_focus_even_in_the_selected_task() {
        for event_first in [true, false] {
            let mut ws = Workspace::default();
            ws.apply(&live(&["t1", "t5"]));
            ws.select(ws.tabs[0].id);
            assert_eq!(sel(&ws), Some("t1"), "the owner talks to the parent");
            if event_first {
                created(&mut ws, "t2", "t1");
                ws.child_started("t2", "t1", true, ws.snapshots());
            } else {
                assert!(ws.child_started("t2", "t1", true, ws.snapshots()));
                created(&mut ws, "t2", "t1");
            }
            assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t2"], "{event_first}");
            assert_eq!(ws.tabs[0].focused, "t1", "the focus stays: {event_first}");
            assert_eq!(sel(&ws), Some("t1"), "{event_first}");
        }
        // The owner's own split still takes the focus.
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        ws.split_focused(Dir::Row, "t9");
        created(&mut ws, "t9", "t1");
        assert_eq!(sel(&ws), Some("t9"));
    }

    #[test]
    fn a_pane_child_before_its_event_waits_for_its_record() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t5"]));
        ws.select(ws.tabs[1].id);
        let before = ws.selected;
        assert!(
            ws.child_started("t2", "t1", true, ws.snapshots()),
            "its record is applied"
        );
        created(&mut ws, "t2", "t1");
        assert_eq!(ws.tabs[0].layout.leaves(), ["t1", "t2"]);
        assert_eq!(ws.selected, before);
        assert!(ws.pending.is_empty());
    }

    #[test]
    fn the_removed_list_is_bounded() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        for i in 0..=REMOVED_MAX {
            ws.apply(&CoreEvent::Removed {
                terminal: format!("t{i}"),
            });
        }
        assert_eq!(ws.removed.len(), REMOVED_MAX);
        assert!(
            ws.child_started("t0", "t1", false, ws.snapshots()),
            "the oldest went"
        );
        assert!(!ws.child_started(&format!("t{REMOVED_MAX}"), "t1", false, ws.snapshots()));
    }

    fn named(ws: &mut Workspace, address: &str, parent: &str, name: &str) {
        ws.apply(&CoreEvent::Created(TerminalInfo {
            name: Some(name.into()),
            ..child(address, parent)
        }));
    }

    #[test]
    fn a_child_call_resolves_names_and_refuses_strangers() {
        let mut ws = Workspace::default();
        // Two tasks: t1 with t2 (named web) and its child t3, and t5 with t6 (named web too).
        ws.apply(&live(&["t1", "t5"]));
        named(&mut ws, "t2", "t1", "web");
        named(&mut ws, "t3", "t2", "tests");
        named(&mut ws, "t6", "t5", "web");
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.resolve_child("t1", "t2"), Ok("t2".into()));
        assert_eq!(
            ws.resolve_child("t1", "web"),
            Ok("t2".into()),
            "its own web"
        );
        assert_eq!(ws.resolve_child("t5", "web"), Ok("t6".into()));
        assert_eq!(
            ws.resolve_child("t1", "tests"),
            Ok("t3".into()),
            "a grandchild"
        );
        assert_eq!(ws.resolve_child("t2", "t3"), Ok("t3".into()));
        let refused = Err(ErrorCode::NotAChild);
        assert_eq!(
            ws.resolve_child("t1", "t6"),
            refused,
            "another task's child"
        );
        assert_eq!(ws.resolve_child("t1", "t5"), refused, "another task");
        assert_eq!(ws.resolve_child("t2", "t1"), refused, "its own parent");
        assert_eq!(ws.resolve_child("t1", "t1"), refused, "itself");
        assert_eq!(
            ws.resolve_child("t3", "web"),
            refused,
            "a name up the chain"
        );
        assert_eq!(ws.resolve_child("t1", "t9"), refused, "unknown");
        assert_eq!(ws.resolve_child("t1", "nobody"), refused, "unknown name");
        // An address wins over a name: a child named after a stranger's address is not it.
        named(&mut ws, "t7", "t1", "t6");
        assert_eq!(ws.resolve_child("t1", "t6"), refused);
        // A finished child still resolves.
        finished(&mut ws, "t2", Some(0));
        assert_eq!(ws.resolve_child("t1", "web"), Ok("t2".into()));
    }
}
