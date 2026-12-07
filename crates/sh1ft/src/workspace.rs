//! The tabs: which terminals the window shows, in which order, which one is selected. The core
//! decides which terminals exist; `ui.json` keeps only order and selection.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

/// Whether the window holds a terminal view for a tab.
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
pub struct Tab {
    pub address: String,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub status: Option<Status>,
    /// Confirmed by the core; tabs loaded from `ui.json` are not until the first snapshot.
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

impl Tab {
    fn new(address: &str) -> Tab {
        Tab {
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

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Workspace {
    pub tabs: Vec<Tab>,
    pub selected: Option<String>,
}

/// `ui.json`.
#[derive(Serialize, Deserialize)]
struct Saved {
    tabs: Vec<String>,
    selected: Option<String>,
}

impl Workspace {
    /// A missing or broken file is an empty workspace.
    pub fn load(path: &Path) -> Workspace {
        let Some(saved) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
        else {
            return Workspace::default();
        };
        Workspace {
            tabs: saved.tabs.iter().map(|a| Tab::new(a)).collect(),
            selected: saved.selected,
        }
    }

    /// Writes a temporary file beside `path`, then renames it over.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let saved = Saved {
            tabs: self.tabs.iter().map(|t| t.address.clone()).collect(),
            selected: self.selected.clone(),
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&saved)?)?;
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
                if let Some(tab) = self.tab_mut(terminal) {
                    tab.status = status.clone();
                }
                Vec::new()
            }
            CoreEvent::Title { terminal, title } => {
                if let Some(tab) = self.tab_mut(terminal) {
                    tab.title = title.clone();
                }
                Vec::new()
            }
            CoreEvent::Foreground {
                terminal,
                foreground,
            } => {
                if let Some(tab) = self.tab_mut(terminal) {
                    tab.program = foreground.as_ref().map(|f| f.name.clone());
                    tab.cwd = current_cwd(tab.cwd.as_ref(), foreground.as_ref());
                }
                Vec::new()
            }
            CoreEvent::Finished { terminal, .. } => {
                let owned = self.tab_mut(terminal).is_some_and(|t| t.owned);
                self.remove(terminal);
                if owned {
                    vec![Effect::Remove(terminal.clone())]
                } else {
                    Vec::new()
                }
            }
            CoreEvent::Removed { terminal } => {
                self.remove(terminal);
                Vec::new()
            }
            CoreEvent::Lost { terminal } => match self.tab_mut(terminal) {
                Some(tab) => {
                    tab.pid = None;
                    if tab.view == ViewState::Attached {
                        tab.view = ViewState::Detached;
                        vec![Effect::Detach(terminal.clone())]
                    } else {
                        Vec::new()
                    }
                }
                None => Vec::new(),
            },
            CoreEvent::Restarted(info) => {
                self.upsert(info);
                match self.tab_mut(&info.address) {
                    Some(tab) if tab.view != ViewState::None => {
                        tab.view = ViewState::Attached;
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

    /// Records what the window did with a tab's view.
    pub fn set_view(&mut self, address: &str, view: ViewState) {
        if let Some(tab) = self.tab_mut(address) {
            tab.view = view;
        }
    }

    pub fn select(&mut self, address: &str) {
        if self.tabs.iter().any(|t| t.address == address) {
            self.selected = Some(address.to_owned());
        }
    }

    /// `cmd-1`..`cmd-9`, from 0; past the last tab nothing changes.
    pub fn select_index(&mut self, i: usize) {
        if let Some(tab) = self.tabs.get(i) {
            self.selected = Some(tab.address.clone());
        }
    }

    pub fn select_next(&mut self) {
        self.step(1);
    }

    pub fn select_prev(&mut self) {
        self.step(self.tabs.len().saturating_sub(1));
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_deref()?;
        self.tabs.iter().position(|t| t.address == selected)
    }

    fn step(&mut self, by: usize) {
        if self.tabs.is_empty() {
            return;
        }
        let next = self
            .selected_index()
            .map_or(0, |i| (i + by) % self.tabs.len());
        self.selected = Some(self.tabs[next].address.clone());
    }

    /// Replaces the set: saved order for known terminals, new ones appended, unknown and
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
            .tabs
            .iter()
            .filter(|t| !known(&t.address))
            .map(|t| t.address.clone())
            .collect();
        for address in &stale {
            self.remove(address);
        }
        for info in infos {
            if info.state == "finished" {
                if info.labels.contains_key(LABEL) {
                    effects.push(Effect::Remove(info.address.clone()));
                }
                continue;
            }
            let seen = self.tab_mut(&info.address).map(|t| t.pid);
            self.upsert(info);
            let tab = self.tab_mut(&info.address).expect("upserted");
            effects.extend(reattach(tab, seen.flatten(), info.pid));
        }
        if self.selected.is_none() || self.selected_index().is_none() {
            self.selected = self.tabs.first().map(|t| t.address.clone());
        }
        effects
    }

    fn upsert(&mut self, info: &TerminalInfo) {
        match self.tab_mut(&info.address) {
            Some(tab) => tab.update(info),
            None => {
                let mut tab = Tab::new(&info.address);
                tab.update(info);
                self.tabs.push(tab);
            }
        }
    }

    /// Drops a tab; a selected one passes the selection to the next, else the previous.
    fn remove(&mut self, address: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.address == address) else {
            return;
        };
        self.tabs.remove(i);
        if self.selected.as_deref() == Some(address) {
            let neighbor = self
                .tabs
                .get(i)
                .or_else(|| i.checked_sub(1).and_then(|p| self.tabs.get(p)));
            self.selected = neighbor.map(|t| t.address.clone());
        }
    }

    fn tab_mut(&mut self, address: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.address == address)
    }
}

/// Lost and Restarted may both fall in a `missed` window: the snapshot's pid tells what happened.
/// No program: the stream is dead, detach. Another program than the one attached: its stream
/// was closed, attach again.
fn reattach(tab: &mut Tab, seen: Option<u32>, now: Option<u32>) -> Vec<Effect> {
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
pub fn display_title(tab: &Tab, info: Option<&TerminalInfo>) -> String {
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
        assert_eq!(ws.tabs[0].cwd.as_deref(), Some(Path::new("/start")));
        ws.apply(&CoreEvent::Foreground {
            terminal: "t1".into(),
            foreground: Some(foreground("zsh", "/work/project")),
        });
        assert_eq!(ws.tabs[0].cwd.as_deref(), Some(Path::new("/work/project")));
        started.foreground = Some(foreground("zsh", "/work/other"));
        ws.apply(&CoreEvent::Snapshot(vec![started]));
        assert_eq!(ws.tabs[0].cwd.as_deref(), Some(Path::new("/work/other")));
    }

    fn live(addresses: &[&str]) -> CoreEvent {
        CoreEvent::Snapshot(addresses.iter().map(|a| info(a, "live")).collect())
    }

    fn order(ws: &Workspace) -> Vec<&str> {
        ws.tabs.iter().map(|t| t.address.as_str()).collect()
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
        assert_eq!(ws.selected.as_deref(), Some("t1"));
        assert!(effects.is_empty(), "{effects:?}");
        assert!(ws.tabs.iter().all(|t| t.live));
    }

    /// Review Focus 4: entries for terminals gone while the app was closed.
    #[test]
    fn stale_saved_entries_dropped() {
        let mut ws = saved(&["t1", "t9", "t2"], Some("t9"));
        ws.apply(&live(&["t1", "t2"]));
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(ws.selected.as_deref(), Some("t2"), "the next neighbor");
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
        ws.select("t3");
        let effects = ws.apply(&CoreEvent::Finished {
            terminal: "t3".into(),
            exit_code: Some(0),
        });
        assert_eq!(effects, [Effect::Remove("t3".into())]);
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(ws.selected.as_deref(), Some("t2"), "no next: the previous");
        ws.apply(&CoreEvent::Finished {
            terminal: "t1".into(),
            exit_code: None,
        });
        ws.apply(&CoreEvent::Finished {
            terminal: "t2".into(),
            exit_code: None,
        });
        assert_eq!(ws.selected, None);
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
        assert_eq!(ws.tabs[0].status, Some(status));
    }

    #[test]
    fn lost_then_restarted_reattaches() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1", "t2"]));
        ws.select("t2");
        ws.set_view("t1", ViewState::Attached);
        let lost = ws.apply(&CoreEvent::Lost {
            terminal: "t1".into(),
        });
        assert_eq!(lost, [Effect::Detach("t1".into())]);
        assert!(ws.tabs[0].live);
        let restarted = ws.apply(&CoreEvent::Restarted(info("t1", "live")));
        assert_eq!(restarted, [Effect::Attach("t1".into())]);
        assert_eq!(order(&ws), ["t1", "t2"]);
        assert_eq!(ws.selected.as_deref(), Some("t2"));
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
        assert_eq!(ws.tabs[0].view, ViewState::Attached);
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
        ws.select("t1");
        ws.save(&path).unwrap();
        let back = Workspace::load(&path);
        assert_eq!(order(&back), ["t2", "t1"]);
        assert_eq!(back.selected.as_deref(), Some("t1"));
        assert!(!back.tabs[0].live, "unconfirmed until the core says so");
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
        assert_eq!(ws.selected.as_deref(), Some("t3"));
        ws.select_next();
        assert_eq!(ws.selected.as_deref(), Some("t1"));
        ws.select_prev();
        assert_eq!(ws.selected.as_deref(), Some("t3"));
        ws.select_index(8);
        assert_eq!(
            ws.selected.as_deref(),
            Some("t3"),
            "no ninth tab: unchanged"
        );
    }

    #[test]
    fn title_falls_back_to_program_then_address() {
        let mut ws = Workspace::default();
        ws.apply(&live(&["t1"]));
        let tab = &ws.tabs[0];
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
}
