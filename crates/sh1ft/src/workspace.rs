//! The tabs and their panes: which terminals the window shows, how each tab splits them, which
//! tab is selected and which pane has its focus. The core decides which terminals exist;
//! `ui.json` keeps the rest.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

use crate::layout::{Dir, Direction, Layout, Rect, RemoveResult};
use crate::sidebar;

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
    pub status: Option<Status>,
    /// Confirmed by the core; panes loaded from `ui.json` are not until the first snapshot.
    pub live: bool,
    /// Foreground program name.
    pub program: Option<String>,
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
            status: None,
            live: false,
            program: None,
            pid: None,
            view: ViewState::None,
            owned: false,
        }
    }

    fn update(&mut self, info: &TerminalInfo) {
        self.title = info.title.clone();
        self.cwd = current_cwd(info.cwd.as_ref(), info.foreground.as_ref());
        self.owned = info.labels.contains_key(LABEL);
        self.status = info.status.clone();
        self.program = info.foreground.as_ref().map(|f| f.name.clone());
        self.pid = info.pid;
        self.live = true;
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
    next_id: u64,
    pending: Vec<PendingSplit>,
}

const VERSION: u32 = 2;

/// `ui.json`, version 2.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    tabs: Vec<SavedTab>,
    /// Index into `tabs`.
    selected: Option<usize>,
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
        let (tabs, selected) = match saved {
            AnySaved::V2(saved) if saved.version == VERSION => (
                saved
                    .tabs
                    .into_iter()
                    .map(|t| (t.layout, t.focused))
                    .collect::<Vec<_>>(),
                saved.selected,
            ),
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
        let mut ws = Workspace::default();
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

    /// What `ui.json` keeps.
    pub fn saved(&self) -> Saved {
        Saved {
            version: VERSION,
            tabs: self
                .tabs
                .iter()
                .map(|t| SavedTab {
                    layout: t.layout.clone(),
                    focused: t.focused.clone(),
                })
                .collect(),
            selected: self.selected_index(),
        }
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
                if let Some(pane) = self.pane_mut(terminal) {
                    pane.status = status.clone();
                }
                Vec::new()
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
                    pane.program = foreground.as_ref().map(|f| f.name.clone());
                    pane.cwd = current_cwd(pane.cwd.as_ref(), foreground.as_ref());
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

    pub fn focused_address(&self) -> Option<&str> {
        self.focused_pane().map(|p| p.address.as_str())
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
    }

    /// `cmd-1`..`cmd-9`, from 0; past the last tab nothing changes.
    pub fn select_index(&mut self, i: usize) {
        if let Some(tab) = self.tabs.get(i) {
            self.selected = Some(tab.id);
        }
    }

    pub fn select_next(&mut self) {
        self.step(1);
    }

    pub fn select_prev(&mut self) {
        self.step(self.tabs.len().saturating_sub(1));
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected?;
        self.tabs.iter().position(|t| t.id == id)
    }

    fn step(&mut self, by: usize) {
        if self.tabs.is_empty() {
            return;
        }
        let next = self
            .selected_index()
            .map_or(0, |i| (i + by) % self.tabs.len());
        self.selected = Some(self.tabs[next].id);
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
        match self.pane_mut(&info.address) {
            Some(pane) => pane.update(info),
            None => {
                let mut pane = Pane::new(&info.address);
                pane.update(info);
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
                let tab = self.tabs.remove(i);
                if self.selected == Some(tab.id) {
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
}
