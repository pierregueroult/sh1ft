//! The tabs and their panes: which terminals the window shows, how each tab splits them, which
//! tab is selected and which pane has its focus. The core decides which terminals exist;
//! `ui.json` keeps the rest.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

use crate::diff::{diff_leaf, diff_target};
use crate::layout::{Dir, Direction, Layout, Rect, RemoveResult};
use crate::pins::Recipe;
use crate::{sections, sidebar};

/// A pinned terminal: its recipe, and the terminal running it while there is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub recipe: Recipe,
    pub address: Option<String>,
}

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
    pub title: String,
    pub cwd: Option<PathBuf>,
    /// The checkout and repository `cwd` belongs to: the sidebar groups tabs by them.
    pub project: Option<sections::Project>,
    pub status: Option<Status>,
    /// Done or failed while on another pane, and not focused since.
    pub unseen: bool,
    /// When the state last changed, ms since the epoch: the core's word for it, else when this
    /// window saw it change.
    pub since: Option<u64>,
    /// Confirmed by the core; panes loaded from `ui.json` are not until the first snapshot.
    pub live: bool,
    /// Foreground program name.
    pub program: Option<String>,
    /// The foreground program's argv, when it is not the terminal's own program (the shell).
    pub command: Option<Vec<String>>,
    /// The program's pid as last seen: a snapshot with another one means a new program, and a
    /// new attach stream.
    pub pid: Option<u32>,
    pub view: ViewState,
    /// Started by sh1ft (it carries `LABEL`): removed from the core once finished.
    pub owned: bool,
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
            title: String::new(),
            cwd: None,
            project: None,
            status: None,
            unseen: false,
            since: None,
            live: false,
            program: None,
            command: None,
            pid: None,
            view: ViewState::None,
            owned: false,
        }
    }

    /// `on_screen`: the pane has the focus, so a change of status is seen as it happens.
    fn update(&mut self, info: &TerminalInfo, on_screen: bool) {
        self.title = info.title.clone();
        self.set_cwd(current_cwd(info.cwd.as_ref(), info.foreground.as_ref()));
        self.owned = info.labels.contains_key(LABEL);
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
        self.status = status;
    }
}

/// Now, in ms since the epoch, as the core counts.
/// The user's home folder: where a recipe without a known folder runs.
fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Which list the sidebar shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarMode {
    #[default]
    Terminals,
    Agents,
}

/// What the sidebar remembers between launches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    pub mode: SidebarMode,
    /// The sections and folders folded or opened against their default, by key.
    pub open: BTreeMap<String, bool>,
}

impl SidebarPrefs {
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

/// Panes split side by side or stacked, one of them focused.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: u64,
    pub layout: Layout,
    pub focused: String,
    /// The focused pane fills the tab.
    pub zoomed: bool,
}

/// A split asked for whose terminal has not shown up yet.
#[derive(Debug, Clone, PartialEq)]
struct PendingSplit {
    new: String,
    beside: String,
    dir: Dir,
}

/// Splits whose terminal never came are forgotten past this many.
const PENDING_MAX: usize = 16;

/// What one resize step moves a boundary by, as a share of the tab.
pub const RESIZE_STEP: f32 = 0.05;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Workspace {
    pub panes: Vec<Pane>,
    pub tabs: Vec<Tab>,
    pub selected: Option<u64>,
    pub sidebar: SidebarPrefs,
    pub pins: Vec<Pin>,
    pub awake: crate::awake::Mode,
    /// The listed tab selected before a pin: where leaving the pin goes back to.
    before_pin: Option<u64>,
    next_id: u64,
    pending: Vec<PendingSplit>,
    /// The window is in the background: the focused pane is not on anyone's screen.
    away: bool,
}

const VERSION: u32 = 2;

/// `ui.json`, version 2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    tabs: Vec<SavedTab>,
    /// Index into `tabs`.
    selected: Option<usize>,
    #[serde(default)]
    sidebar: SidebarPrefs,
    #[serde(default)]
    pins: Vec<Pin>,
    #[serde(default)]
    awake: crate::awake::Mode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedTab {
    layout: Layout,
    focused: String,
}

/// `ui.json` version 1: one terminal per tab.
#[derive(Deserialize)]
struct SavedV1 {
    tabs: Vec<String>,
    selected: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AnySaved {
    V2(Saved),
    V1(SavedV1),
}

impl Workspace {
    /// A missing, broken or newer file is an empty workspace. A pane listed twice stays in its
    /// first tab, ratios are brought back in range, a focus on no pane goes to the first one.
    pub fn load(path: &Path) -> Workspace {
        let Some(saved) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AnySaved>(&bytes).ok())
        else {
            return Workspace::default();
        };
        let mut sidebar = SidebarPrefs::default();
        let mut pins = Vec::new();
        let mut awake = crate::awake::Mode::default();
        let (tabs, selected) = match saved {
            AnySaved::V2(saved) if saved.version == VERSION => {
                sidebar = saved.sidebar;
                pins = saved.pins;
                awake = saved.awake;
                (
                    saved
                        .tabs
                        .into_iter()
                        .map(|t| (t.layout, t.focused))
                        .collect::<Vec<_>>(),
                    saved.selected,
                )
            }
            AnySaved::V2(_) => return Workspace::default(),
            AnySaved::V1(v1) => {
                let selected = v1
                    .selected
                    .and_then(|s| v1.tabs.iter().position(|a| *a == s));
                let tabs = v1
                    .tabs
                    .into_iter()
                    .map(|a| (Layout::Leaf(a.clone()), a))
                    .collect();
                (tabs, selected)
            }
        };
        let mut ws = Workspace {
            sidebar,
            pins,
            awake,
            ..Workspace::default()
        };
        let mut seen = HashSet::new();
        for (i, (mut layout, focused)) in tabs.into_iter().enumerate() {
            layout.sanitize();
            let leaves: Vec<String> = layout.leaves().into_iter().map(str::to_owned).collect();
            let mut empty = false;
            for address in leaves {
                if !seen.insert(address.clone()) && layout.remove(&address) == RemoveResult::Empty {
                    empty = true;
                    break;
                }
            }
            if empty {
                continue;
            }
            let leaves = layout.leaves();
            let focused = if leaves.contains(&focused.as_str()) {
                focused
            } else {
                leaves[0].to_owned()
            };
            ws.panes.extend(leaves.into_iter().map(Pane::new));
            let id = ws.new_id();
            if selected == Some(i) {
                ws.selected = Some(id);
            }
            ws.tabs.push(Tab {
                id,
                layout,
                focused,
                zoomed: false,
            });
        }
        if ws.selected.is_none() {
            ws.selected = ws.tabs.first().map(|t| t.id);
        }
        ws
    }

    /// Drops every terminal `ui.json` named, for a launch after a clean quit: they were all
    /// stopped. Pins keep their recipes, the sidebar and the awake mode stay.
    pub fn forget_terminals(&mut self) {
        self.panes.clear();
        self.tabs.clear();
        self.selected = None;
        self.before_pin = None;
        self.pending.clear();
        for pin in &mut self.pins {
            pin.address = None;
        }
    }

    /// What `ui.json` keeps.
    pub fn saved(&self) -> Saved {
        Saved {
            version: VERSION,
            tabs: self.tabs.iter().filter_map(saved_tab).collect(),
            selected: self.saved_selection(),
            sidebar: self.sidebar.clone(),
            pins: self.pins.clone(),
            awake: self.awake,
        }
    }

    /// The selected tab's index among the saved ones: tabs holding only diff panes are not
    /// saved.
    fn saved_selection(&self) -> Option<usize> {
        let id = self.selected?;
        let kept: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| saved_tab(t).is_some())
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

    pub fn apply(&mut self, event: &CoreEvent) -> Vec<Effect> {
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
                let waits = |p: &Pane| {
                    sections::section(p.status.as_ref(), p.unseen)
                        == Some(sections::Section::Attention)
                };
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
            CoreEvent::Finished { terminal, .. } => {
                let owned = self.pane(terminal).is_some_and(|p| p.owned);
                self.remove_pane(terminal);
                if owned {
                    vec![Effect::Remove(terminal.clone())]
                } else {
                    Vec::new()
                }
            }
            CoreEvent::Removed { terminal } => {
                self.remove_pane(terminal);
                Vec::new()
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
        self.tabs.iter().find(|t| t.layout.contains(address))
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

    /// The pane a tab stands for in lists: its focused terminal, else the terminal of its
    /// focused diff pane, else its first terminal.
    pub fn tab_pane(&self, tab: &Tab) -> Option<&Pane> {
        self.pane(&tab.focused)
            .or_else(|| diff_target(&tab.focused).and_then(|t| self.pane(t)))
            .or_else(|| tab.layout.leaves().into_iter().find_map(|a| self.pane(a)))
    }

    /// Opens the diff pane of `terminal` right of it and focuses it: `Some(true)`. One open
    /// already is focused: `Some(false)`. `None` when no tab holds `terminal`.
    pub fn open_diff(&mut self, terminal: &str) -> Option<bool> {
        let leaf = diff_leaf(terminal);
        if self.tab_of(&leaf).is_some() {
            self.focus(&leaf);
            return Some(false);
        }
        // Only a running terminal gets a diff pane.
        self.pane(terminal)?;
        let tab = self.tabs.iter_mut().find(|t| t.layout.contains(terminal))?;
        tab.layout.split(terminal, Dir::Row, &leaf);
        tab.focused = leaf;
        tab.zoomed = false;
        self.selected = Some(tab.id);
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
            .layout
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

    /// Selects the pane's tab and focuses it there; moving off a zoomed pane unzooms.
    pub fn focus(&mut self, address: &str) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.layout.contains(address)) else {
            return;
        };
        if tab.focused != address {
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

    /// Splits the focused pane for the terminal `new`: placed now if it is already here alone in
    /// its own tab (its `created` came first), else when it appears.
    pub fn split_focused(&mut self, dir: Dir, new: &str) {
        let Some(beside) = self.focused_address().map(str::to_owned) else {
            return;
        };
        if beside == new {
            return;
        }
        let alone = Layout::Leaf(new.to_owned());
        let lone_tab = self.tabs.iter().position(|t| t.layout == alone);
        if lone_tab.is_none() && self.tab_of(new).is_some() {
            return;
        }
        if self.pending.len() >= PENDING_MAX {
            self.pending.remove(0);
        }
        self.pending.push(PendingSplit {
            new: new.to_owned(),
            beside,
            dir,
        });
        if let Some(i) = lone_tab {
            self.tabs.remove(i);
            self.place(new);
        }
    }

    /// Puts a pane no tab holds: beside the pane a pending split waits on, else in a new tab.
    pub fn place(&mut self, address: &str) {
        if self.tab_of(address).is_some() {
            return;
        }
        if let Some(i) = self.pending.iter().position(|p| p.new == address) {
            let split = self.pending.remove(i);
            if let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|t| t.layout.contains(&split.beside))
            {
                tab.layout.split(&split.beside, split.dir, address);
                tab.focused = address.to_owned();
                tab.zoomed = false;
                return;
            }
        }
        let id = self.new_id();
        self.tabs.push(Tab {
            id,
            layout: Layout::Leaf(address.to_owned()),
            focused: address.to_owned(),
            zoomed: false,
        });
        // A pin's recipe started this terminal: it shows.
        if self
            .pins
            .iter()
            .any(|p| p.address.as_deref() == Some(address))
        {
            self.selected = Some(id);
        }
    }

    /// `cmd-1`..`cmd-9`, from 0 among the listed tabs; past the last one nothing changes.
    pub fn select_index(&mut self, i: usize) {
        let id = self.listed_tabs().nth(i).map(|t| t.id);
        if id.is_some() {
            self.selected = id;
        }
    }

    /// Selects a tab by its id, pinned or not.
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

    /// The tabs the sidebar lists and the numbers count: all but the pins'.
    pub fn listed_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(|t| !self.is_pin_tab(t))
    }

    /// The tab holds a pin's terminal.
    pub fn is_pin_tab(&self, tab: &Tab) -> bool {
        self.pins
            .iter()
            .filter_map(|p| p.address.as_deref())
            .any(|a| tab.layout.contains(a))
    }

    /// Pins the focused pane: its program and folder become a recipe, and the pane, alone in a
    /// tab of its own, leaves the tab list. False when there is no pane or it is pinned already.
    pub fn pin_focused(&mut self) -> bool {
        let Some(pane) = self.focused_pane() else {
            return false;
        };
        let address = pane.address.clone();
        if self
            .pins
            .iter()
            .any(|p| p.address.as_deref() == Some(&address))
        {
            return false;
        }
        let recipe = Recipe {
            argv: pane.command.clone().unwrap_or_default(),
            cwd: pane.cwd.clone().unwrap_or_else(home),
        };
        if self
            .selected_tab()
            .is_some_and(|t| t.layout.leaves().len() > 1)
        {
            self.take_out(&address);
        }
        self.pins.push(Pin {
            recipe,
            address: Some(address),
        });
        true
    }

    /// Moves `address` out of its split into a new selected tab right after it.
    fn take_out(&mut self, address: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.layout.contains(address)) else {
            return;
        };
        let tab = &mut self.tabs[i];
        if let RemoveResult::Removed { sibling_focus } = tab.layout.remove(address) {
            if tab.focused == address {
                tab.focused = sibling_focus;
            }
            tab.zoomed = false;
        }
        self.before_pin = Some(tab.id);
        let id = self.new_id();
        self.tabs.insert(
            i + 1,
            Tab {
                id,
                layout: Layout::Leaf(address.to_owned()),
                focused: address.to_owned(),
                zoomed: false,
            },
        );
        self.selected = Some(id);
    }

    /// Unpins: the terminal, if it runs, is an ordinary tab again.
    pub fn unpin(&mut self, i: usize) {
        if i < self.pins.len() {
            self.pins.remove(i);
        }
    }

    /// The pin whose tab is selected.
    pub fn pin_of_selected(&self) -> Option<usize> {
        let tab = self.selected_tab()?;
        self.pins
            .iter()
            .position(|p| p.address.as_deref().is_some_and(|a| tab.layout.contains(a)))
    }

    /// The pin's terminal runs in a tab.
    pub fn pin_running(&self, i: usize) -> bool {
        self.pin_tab(i).is_some()
    }

    fn pin_tab(&self, i: usize) -> Option<&Tab> {
        let address = self.pins.get(i)?.address.as_deref()?;
        self.tab_of(address)
    }

    /// Selects a running pin's tab; false when it is stopped (its recipe has to run).
    pub fn select_pin(&mut self, i: usize) -> bool {
        let Some(id) = self.pin_tab(i).map(|t| t.id) else {
            return false;
        };
        self.remember_listed();
        self.selected = Some(id);
        true
    }

    /// The pin's recipe started `address`: its tab is the pin's, selected once it shows up.
    pub fn pin_started(&mut self, i: usize, address: &str) {
        let Some(pin) = self.pins.get_mut(i) else {
            return;
        };
        pin.address = Some(address.to_owned());
        self.remember_listed();
        if let Some(id) = self.tab_of(address).map(|t| t.id) {
            self.selected = Some(id);
        }
    }

    /// Back from a pin to the listed tab selected before, else the first one.
    pub fn leave_pin(&mut self) {
        let before = self
            .before_pin
            .filter(|id| self.listed_tabs().any(|t| t.id == *id));
        self.selected = before.or_else(|| self.listed_tabs().next().map(|t| t.id));
    }

    fn remember_listed(&mut self) {
        if let Some(tab) = self.selected_tab()
            && !self.is_pin_tab(tab)
        {
            self.before_pin = Some(tab.id);
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected?;
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Next or previous among the listed tabs; from a pin, the first or the last.
    fn step(&mut self, forward: bool) {
        let listed: Vec<u64> = self.listed_tabs().map(|t| t.id).collect();
        if listed.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|id| listed.iter().position(|l| *l == id));
        let n = listed.len();
        let next = match (at, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.selected = Some(listed[next]);
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Replaces the set: saved layouts for known terminals, new ones placed, unknown and
    /// finished ones dropped (finished ones also `Remove`d), detached views attached again
    /// once their new shell runs.
    fn snapshot(&mut self, infos: &[TerminalInfo]) -> Vec<Effect> {
        let mut effects = Vec::new();
        let known = |a: &str| {
            infos
                .iter()
                .any(|i| i.address == a && i.state != "finished")
        };
        let stale: Vec<String> = self
            .panes
            .iter()
            .filter(|p| !known(&p.address))
            .map(|p| p.address.clone())
            .collect();
        for address in &stale {
            self.remove_pane(address);
        }
        for info in infos {
            if info.state == "finished" {
                if info.labels.contains_key(LABEL) {
                    effects.push(Effect::Remove(info.address.clone()));
                }
                continue;
            }
            let seen = self.pane(&info.address).map(|p| p.pid);
            self.upsert(info);
            let pane = self.pane_mut(&info.address).expect("upserted");
            effects.extend(reattach(pane, seen.flatten(), info.pid));
        }
        if self.selected_index().is_none() {
            self.selected = self.tabs.first().map(|t| t.id);
        }
        effects
    }

    fn upsert(&mut self, info: &TerminalInfo) {
        let on_screen = self.on_screen(&info.address);
        match self.pane_mut(&info.address) {
            Some(pane) => pane.update(info, on_screen),
            None => {
                let mut pane = Pane::new(&info.address);
                pane.update(info, on_screen);
                self.panes.push(pane);
            }
        }
        self.place(&info.address);
    }

    /// Drops a pane: its sibling takes its place and, if it had the focus, the focus. A tab
    /// left empty goes; a selected one passes the selection to the next tab, else the previous.
    fn remove_pane(&mut self, address: &str) {
        self.panes.retain(|p| p.address != address);
        self.pending.retain(|p| p.new != address);
        // A pin's tab left with diff panes only closes them with its terminal: it then goes as
        // an emptied pin tab does, never listed.
        let pinned = self
            .pins
            .iter()
            .any(|p| p.address.as_deref() == Some(address));
        if pinned && let Some(tab) = self.tabs.iter().find(|t| t.layout.contains(address)) {
            let leaves = tab.layout.leaves();
            let others: Vec<String> = leaves
                .into_iter()
                .filter(|leaf| *leaf != address)
                .map(str::to_owned)
                .collect();
            if others.iter().all(|leaf| diff_target(leaf).is_some()) {
                for leaf in others {
                    self.remove_leaf(&leaf);
                }
            }
        }
        self.remove_leaf(address);
    }

    /// Takes a leaf out of its tab's layout, as [`Workspace::remove_pane`] says.
    fn remove_leaf(&mut self, address: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.layout.contains(address)) else {
            return;
        };
        let tab = &mut self.tabs[i];
        match tab.layout.remove(address) {
            RemoveResult::Removed { sibling_focus } => {
                if tab.focused == address {
                    tab.focused = sibling_focus;
                    tab.zoomed = false;
                }
            }
            RemoveResult::Empty => {
                let pinned = self
                    .pins
                    .iter()
                    .any(|p| p.address.as_deref() == Some(address));
                let tab = self.tabs.remove(i);
                if pinned && self.selected == Some(tab.id) {
                    self.leave_pin();
                } else if self.selected == Some(tab.id) {
                    let neighbor = self
                        .tabs
                        .get(i)
                        .or_else(|| i.checked_sub(1).and_then(|p| self.tabs.get(p)));
                    self.selected = neighbor.map(|t| t.id);
                }
            }
            RemoveResult::Absent => {}
        }
    }
}

/// A tab as `ui.json` keeps it: without its diff panes, never restored; `None` when nothing
/// else is left.
fn saved_tab(tab: &Tab) -> Option<SavedTab> {
    let mut layout = tab.layout.clone();
    for leaf in tab.layout.leaves() {
        if diff_target(leaf).is_some() && layout.remove(leaf) == RemoveResult::Empty {
            return None;
        }
    }
    let focused = match diff_target(&tab.focused) {
        Some(terminal) if layout.contains(terminal) => terminal.to_owned(),
        Some(_) => layout.leaves().first()?.to_string(),
        None => tab.focused.clone(),
    };
    Some(SavedTab { layout, focused })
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

    fn listed(ws: &Workspace) -> Vec<&str> {
        ws.listed_tabs().map(|t| t.focused.as_str()).collect()
    }

    fn htop(address: &str) -> TerminalInfo {
        let mut info = info(address, "live");
        info.pid = Some(10);
        info.cwd = Some("/x".into());
        info.foreground = Some(sh1ft_hc::Foreground {
            pid: 11,
            name: "htop".into(),
            argv: vec!["htop".into()],
            cwd: "/x".into(),
        });
        info
    }

    #[test]
    fn a_program_started_later_is_the_one_pinned() {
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
        assert!(ws.pin_focused());
        assert_eq!(ws.pins[0].recipe.argv, ["htop"]);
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
    fn a_pinned_tab_leaves_the_tab_list() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            info("a", "live"),
            htop("h"),
            info("b", "live"),
        ]));
        ws.focus("h");
        assert!(ws.pin_focused());
        assert_eq!(ws.pins.len(), 1);
        assert_eq!(ws.pins[0].recipe.argv, ["htop"]);
        assert_eq!(ws.pins[0].recipe.cwd, std::path::Path::new("/x"));
        assert_eq!(listed(&ws), ["a", "b"]);
        assert!(!ws.pin_focused(), "pinned once");
        assert_eq!(
            sections::folder_groups(&ws)
                .iter()
                .flat_map(|g| g.checkouts.iter().flat_map(|c| c.tabs.clone()))
                .count(),
            2
        );
        ws.select_index(1);
        assert_eq!(sel(&ws), Some("b"));
        ws.select_next();
        assert_eq!(sel(&ws), Some("a"));
        ws.select_prev();
        assert_eq!(sel(&ws), Some("b"));
    }

    #[test]
    fn pinning_a_pane_of_a_split_takes_it_out_of_its_tab() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["a"]));
        ws.split_focused(Dir::Row, "h");
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h")]));
        ws.focus("h");
        assert!(ws.pin_focused());
        assert_eq!(listed(&ws), ["a"]);
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(ws.tab_of("a").unwrap().layout, Layout::Leaf("a".into()));
        assert_eq!(sel(&ws), Some("h"), "the pin stays on screen");
    }

    #[test]
    fn a_pin_outlives_its_terminal_and_runs_again() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h")]));
        ws.focus("h");
        ws.pin_focused();
        ws.apply(&live(&["a"]));
        assert_eq!(ws.pins.len(), 1);
        assert!(!ws.pin_running(0));
        assert!(!ws.select_pin(0), "a stopped pin runs its recipe instead");
        assert_eq!(sel(&ws), Some("a"));
        ws.pin_started(0, "h2");
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h2")]));
        assert!(ws.pin_running(0));
        assert_eq!(sel(&ws), Some("h2"));
        assert_eq!(listed(&ws), ["a"]);
        ws.leave_pin();
        assert_eq!(sel(&ws), Some("a"));
    }

    #[test]
    fn leaving_a_pin_goes_back_to_the_last_tab() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            info("a", "live"),
            info("b", "live"),
            htop("h"),
        ]));
        ws.focus("h");
        ws.pin_focused();
        ws.select_index(1);
        assert!(ws.select_pin(0));
        assert_eq!(ws.pin_of_selected(), Some(0));
        ws.leave_pin();
        assert_eq!(sel(&ws), Some("b"));
        assert_eq!(ws.pin_of_selected(), None);
    }

    #[test]
    fn unpinning_lists_the_tab_again() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h")]));
        ws.focus("h");
        ws.pin_focused();
        ws.unpin(0);
        assert!(ws.pins.is_empty());
        assert_eq!(listed(&ws), ["a", "h"]);
    }

    #[test]
    fn pins_are_saved_and_a_lost_one_loads_stopped() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h")]));
        ws.focus("h");
        ws.pin_focused();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.json");
        ws.save(&path).unwrap();
        let mut back = Workspace::load(&path);
        assert_eq!(back.pins, ws.pins);
        back.apply(&live(&["a"]));
        assert!(!back.pin_running(0));
        assert_eq!(listed(&back), ["a"]);
        assert_eq!(back.tabs.len(), 1);
        let (_dir, old) = write(serde_json::json!({"version": 2, "tabs": [], "selected": null}));
        assert!(Workspace::load(&old).pins.is_empty());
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
        ws.sidebar.mode = SidebarMode::Agents;
        ws.sidebar.toggle("section:working", true);
        ws.save(&path).unwrap();
        assert_eq!(Workspace::load(&path).sidebar, ws.sidebar);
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
        std::fs::write(&path, r#"{"version":2,"tabs":[],"selected":null}"#).unwrap();
        assert_eq!(Workspace::load(&path).sidebar, SidebarPrefs::default());
        assert_eq!(SidebarPrefs::default().mode, SidebarMode::Terminals);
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
    fn v2_round_trip_keeps_layout_focus_and_selection() {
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
        assert_eq!(json["version"], 2);
        assert_eq!(json["selected"], 0);
        let back = Workspace::load(&path);
        assert_eq!(back.tabs.len(), 2);
        assert_eq!(back.tabs[0].layout, split(Dir::Column, "t1", "t2"));
        assert_eq!(back.tabs[0].focused, "t2");
        assert_eq!(sel(&back), Some("t2"));
        assert_eq!(back.saved(), ws.saved());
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
            "version": 2,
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

    /// After a clean quit the saved terminals are gone: their layout goes, the pins' recipes,
    /// the sidebar and the awake mode stay, and no pin claims a terminal a new core may reuse.
    #[test]
    fn forget_terminals_keeps_the_preferences() {
        let (_dir, path) = write(serde_json::json!({
            "version": 2,
            "tabs": [
                {"layout": split(Dir::Row, "t1", "t2"), "focused": "t2"},
                {"layout": Layout::Leaf("t3".into()), "focused": "t3"},
            ],
            "selected": 1,
            "sidebar": {"mode": "agents", "open": {"work": false}},
            "pins": [{"recipe": {"argv": ["htop"], "cwd": "/x"}, "address": "t3"}],
            "awake": "on",
        }));
        let mut ws = Workspace::load(&path);
        let (sidebar, awake) = (ws.sidebar.clone(), ws.awake);
        ws.forget_terminals();
        assert!(ws.tabs.is_empty() && ws.panes.is_empty());
        assert_eq!(ws.selected, None);
        assert_eq!(ws.sidebar, sidebar);
        assert_eq!(ws.awake, awake);
        assert_eq!(ws.pins.len(), 1);
        assert_eq!(ws.pins[0].recipe.argv, ["htop"]);
        assert_eq!(ws.pins[0].address, None);
        assert!(!ws.pin_running(0));
    }

    /// A hand-edited or corrupt v2 file: a pane in two tabs, a ratio out of range, a focus on no
    /// pane, a selection past the end.
    #[test]
    fn v2_file_is_sanitized() {
        let mut bad = split(Dir::Row, "t1", "t2");
        if let Layout::Split { ratio, .. } = &mut bad {
            *ratio = 7.;
        }
        let (_dir, path) = write(serde_json::json!({
            "version": 2,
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

    /// A workspace with `t1` and `t2` in tabs of their own, the diff of `t1` open beside it.
    fn with_diff() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.focus("t1");
        assert_eq!(ws.open_diff("t1"), Some(true));
        ws
    }

    #[test]
    fn a_pin_with_its_diff_goes_when_its_terminal_ends() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![info("a", "live"), htop("h")]));
        ws.focus("h");
        assert!(ws.pin_focused());
        assert!(ws.select_pin(0));
        assert_eq!(ws.open_diff("h"), Some(true));
        assert_eq!(ws.focused_leaf(), Some("diff:h"));
        ws.apply(&CoreEvent::Removed {
            terminal: "h".into(),
        });
        assert!(ws.tab_of("diff:h").is_none(), "the diff pane went with it");
        assert_eq!(ws.tabs.len(), 1);
        assert_eq!(listed(&ws), ["a"], "no orphan tab listed");
        assert_eq!(sel(&ws), Some("a"), "back to the listed tab");
        assert_eq!(ws.pins.len(), 1, "the pin itself stays");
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
}
