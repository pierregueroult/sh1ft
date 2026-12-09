//! The main window: the native tab list on the left, the selected terminal in the center.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, Bounds, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseMoveEvent, Pixels, Point, Render, Size, Subscription, Window, actions, div, point,
    prelude::*, px, size,
};
use sh1ft_hc::{AttachRequest, Client, RunRequest, Stream, StreamEvent, SubscribeFilter};
use sh1ft_term::{TermInput, TermIo, TerminalEvent, TerminalView, ViewOptions};

use crate::appearance::ConfigState;
use crate::core::{CorePaths, ensure_core};
use crate::keymap::{Command, KeymapView, Prefix, PrefixOutcome};
use crate::layout::{Dir, Direction, Rect};
use crate::palette::{self, Entry, Palette as PaletteState, Shown};
use crate::panes::{self, DividerDrag};
use crate::sidebar;
use crate::theme;
use crate::workspace::{Effect, LABEL, Saved, ViewState, Workspace};

/// Lines of scrollback kept by a view, and asked back from the core on attach.
const SCROLLBACK: usize = 10_000;

/// What the header says while the core is away.
pub const RECONNECTING: &str = "Reconnecting to the terminal core…";

/// The wait before each attempt to start the core again: doubling from the first, capped.
const RETRY_FIRST: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

/// The wait before attempt `n` (from 0): 0.5 s, 1 s, 2 s, 4 s, then 5 s.
pub fn retry_delay(n: u32) -> Duration {
    RETRY_FIRST
        .checked_mul(1u32.checked_shl(n).unwrap_or(u32::MAX))
        .map_or(RETRY_MAX, |d| d.min(RETRY_MAX))
}

pub use crate::appearance::ReloadConfig;

actions!(
    sh1ft,
    [
        NewTab,
        ClosePane,
        CloseTab,
        SplitRight,
        SplitDown,
        FocusLeft,
        FocusDown,
        FocusUp,
        FocusRight,
        ResizeLeft,
        ResizeDown,
        ResizeUp,
        ResizeRight,
        Zoom,
        NextTab,
        PrevTab,
        OpenSettings,
        Palette,
        Search,
        CopyMode,
        OpenConfig,
        Quit,
    ]
);

/// Selects the tab at that index, from 0.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = sh1ft, no_json)]
pub struct GotoTab(pub usize);

/// Writes text to the focused pane's program, as if typed.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = sh1ft, no_json)]
pub struct SendText(pub String);

/// The default mode's keys, without a config (tests and before the config loads).
pub fn bind_keys(cx: &mut App) {
    crate::keymap::install(cx, &sh1ft_config::Config::default());
}

/// What new terminals start with, and where the tab order is kept.
#[derive(Debug, Clone)]
pub struct WindowSettings {
    /// The user's login shell, started as `<shell> -l`.
    pub shell: String,
    pub home: PathBuf,
    /// `ui.json`; None keeps nothing.
    pub ui_path: Option<PathBuf>,
    /// Open a shell when the core's first snapshot holds no terminal (the app's first launch).
    pub first_shell: bool,
    /// How to start the core again when it goes away; None leaves the window disconnected.
    pub core: Option<CoreLaunch>,
}

/// What `ensure_core` needs to start the core.
#[derive(Debug, Clone)]
pub struct CoreLaunch {
    pub bin: PathBuf,
    pub paths: CorePaths,
    pub env: HashMap<String, String>,
}

pub struct WorkspaceWindow {
    client: Client,
    workspace: Workspace,
    settings: WindowSettings,
    views: HashMap<String, Entity<TerminalView>>,
    /// Terminals this window asked for: each selected as soon as its tab appears.
    pending: HashSet<String>,
    /// The last new tab whose reply was adopted. Replies, and the order the core creates the
    /// terminals in, can differ from the order they were asked in: a reply never takes the
    /// selection from an adopted tab further right.
    adopted: Option<String>,
    /// The pane the keyboard focus was last given to: focus moves only when this changes.
    last_focused: Option<String>,
    /// Counts the connections to the core: work started on an older one is dropped.
    generation: u64,
    /// Starting the core again after it went away, while it runs.
    reconnecting: Option<gpui::Task<()>>,
    focus: FocusHandle,
    /// Each view's `Closed` watch, dropped with the view.
    watches: HashMap<String, Subscription>,
    /// The core's first snapshot was handled (it decides on the first shell).
    snapshot_seen: bool,
    /// The working dots' pulse step, and the timer advancing it while it runs.
    pulse_step: usize,
    pulsing: Option<gpui::Task<()>>,
    /// The center's size at the last render: where the selected tab's panes are laid out.
    center: Size<Pixels>,
    dragging: Option<DividerDrag>,
    /// The prefix machine; None in the default keyboard mode.
    prefix: Option<Prefix>,
    /// A paste held for the user's answer, and the terminal it goes to.
    confirm: Option<(Entity<TerminalView>, String)>,
    /// The command palette or the config problems, while open.
    palette: Option<Shown>,
}

/// A pane never gets smaller than this many columns and rows.
const MIN_COLS: f32 = 10.;
const MIN_ROWS: f32 = 3.;

/// The smallest pane, in pixels: `MIN_COLS` by `MIN_ROWS` cells and the padding.
fn min_pane(window: &Window, cx: &App) -> (f32, f32) {
    let (cell_w, line_h) = sh1ft_term::cell_size(window, cx);
    let padding = cx
        .try_global::<sh1ft_term::Appearance>()
        .map_or((0., 0.), |a| a.padding);
    (
        MIN_COLS * f32::from(cell_w) + 2. * padding.0,
        MIN_ROWS * f32::from(line_h) + 2. * padding.1,
    )
}

/// The window minus the sidebar and the header band.
fn center_of(window: &Window) -> Size<Pixels> {
    let mut center = window.viewport_size();
    center.width -= px(sidebar::WIDTH);
    center.height -= px(theme::HEADER);
    center
}

impl WorkspaceWindow {
    pub fn new(
        client: Client,
        workspace: Workspace,
        settings: WindowSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceWindow {
        subscribe(&client, 0, window, cx);
        // A reload can switch the keyboard mode, the prefix or the mouse options.
        cx.observe_global::<ConfigState>(|w, cx| {
            let config = cx.global::<ConfigState>().config.clone();
            w.set_keymap(&config);
            let options = view_options(cx);
            for view in w.views.values() {
                view.update(cx, |view, _| view.set_options(options));
            }
            cx.notify();
        })
        .detach();
        // GPUI runs a bound key's action before any key listener: while the palette is open,
        // this stops every key before the keymap. The window's capture listener, the first on
        // the path, still gets the key and hands it to the palette.
        let this = cx.entity().downgrade();
        let handle = window.window_handle();
        cx.intercept_keystrokes(move |_, window, cx| {
            let open = window.window_handle() == handle
                && this.upgrade().is_some_and(|w| w.read(cx).palette_open());
            if open {
                cx.stop_propagation();
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window);
        let center = center_of(window);
        WorkspaceWindow {
            client,
            workspace,
            settings,
            views: HashMap::new(),
            pending: HashSet::new(),
            adopted: None,
            last_focused: None,
            generation: 0,
            reconnecting: None,
            focus,
            watches: HashMap::new(),
            snapshot_seen: false,
            pulse_step: 0,
            pulsing: None,
            center,
            dragging: None,
            confirm: None,
            palette: None,
            prefix: cx
                .try_global::<ConfigState>()
                .and_then(|state| Prefix::for_config(&state.config)),
        }
    }

    /// Runs the pulse timer only while the window is active and an agent works.
    fn update_pulse(&mut self, active: bool, cx: &mut Context<Self>) -> Option<usize> {
        let working = self
            .workspace
            .panes
            .iter()
            .any(|p| p.status.as_ref().is_some_and(|s| s.state == "working"));
        if !(active && working) {
            self.pulsing = None;
            self.pulse_step = 0;
            return None;
        }
        if self.pulsing.is_none() {
            self.pulsing = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(theme::PULSE_STEP).await;
                    let alive = this.update(cx, |w, cx| {
                        w.pulse_step = w.pulse_step.wrapping_add(1);
                        cx.notify();
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            }));
        }
        Some(self.pulse_step)
    }

    /// What the header says while the core is away.
    /// The header's one-line notice: the core reconnecting, else the config's problems.
    pub fn notice(&self, cx: &App) -> Option<gpui::SharedString> {
        if self.reconnecting.is_some() {
            return Some(RECONNECTING.into());
        }
        match cx
            .try_global::<ConfigState>()
            .map_or(0, |s| s.problems.len())
        {
            0 => None,
            1 => Some("1 config problem".into()),
            n => Some(format!("{n} config problems").into()),
        }
    }

    /// Opens the list of the config's problems.
    fn show_problems(&mut self, cx: &mut Context<Self>) {
        let list = cx
            .try_global::<ConfigState>()
            .map(|s| s.problems.clone())
            .unwrap_or_default();
        self.palette = Some(Shown::Problems(list));
        cx.notify();
    }

    /// The core went away: starts it again in the background, retrying with a growing wait,
    /// then picks the workspace back up on the new connection.
    fn core_lost(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        if generation != self.generation || self.reconnecting.is_some() {
            return;
        }
        let Some(launch) = self.settings.core.clone() else {
            return;
        };
        self.reconnecting = Some(cx.spawn_in(window, async move |this, cx| {
            let mut attempt = 0;
            let client = loop {
                cx.background_executor().timer(retry_delay(attempt)).await;
                attempt = attempt.saturating_add(1);
                let launch = launch.clone();
                let started = cx
                    .background_spawn(async move {
                        ensure_core(&launch.bin, &launch.paths, &launch.env).await
                    })
                    .await;
                if let Ok(client) = started {
                    break client;
                }
                if this.upgrade().is_none() {
                    return;
                }
            };
            let _ = this.update_in(cx, |w, window, cx| w.reconnected(client, window, cx));
        }));
        cx.notify();
    }

    /// Drops every view of the old connection and subscribes again: the new snapshot keeps the
    /// terminals the core still has, and the selected tab's panes attach again.
    fn reconnected(&mut self, client: Client, window: &mut Window, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.client = client;
        self.reconnecting = None;
        self.views.clear();
        self.watches.clear();
        self.confirm = None;
        self.last_focused = None;
        let addresses: Vec<String> = self
            .workspace
            .panes
            .iter()
            .map(|p| p.address.clone())
            .collect();
        for address in &addresses {
            self.workspace.set_view(address, ViewState::None);
        }
        subscribe(&self.client, self.generation, window, cx);
        self.focus.focus(window);
        cx.notify();
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// Takes the keyboard mode from `config`: the prefix machine or none.
    pub fn set_keymap(&mut self, config: &sh1ft_config::Config) {
        self.prefix = Prefix::for_config(config);
    }

    pub fn prefix_pending(&self) -> bool {
        self.prefix.as_ref().is_some_and(Prefix::is_pending)
    }

    /// The chip the focused pane shows while the prefix waits for its key.
    /// A paste waits for the user's answer.
    pub fn paste_pending(&self) -> bool {
        self.confirm.is_some()
    }

    /// Sends or drops the held paste, then gives the focus back to its terminal.
    fn answer_paste(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((view, text)) = self.confirm.take() else {
            return;
        };
        // Only into the terminal it was meant for, still the one in front.
        if accept && self.selected_view() == Some(&view) {
            view.update(cx, |view, cx| view.paste_confirmed(&text, cx));
        }
        match self.selected_view() {
            Some(view) => view.read(cx).focus_handle().focus(window),
            None => self.focus.focus(window),
        }
        cx.notify();
    }

    /// While a paste waits, enter sends it, escape drops it and other keys do nothing.
    fn confirm_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_paste(true, window, cx),
            "escape" => self.answer_paste(false, window, cx),
            _ => {}
        }
    }

    pub(crate) fn prefix_chip(&self) -> Option<String> {
        let prefix = self.prefix.as_ref().filter(|p| p.is_pending())?;
        Some(crate::keymap::prefix_label(prefix.trigger()))
    }

    pub fn palette_open(&self) -> bool {
        self.palette.is_some()
    }

    /// The palette's query, None unless the command list is open.
    pub fn palette_query(&self) -> Option<&str> {
        match &self.palette {
            Some(Shown::Commands(p)) => Some(&p.query),
            _ => None,
        }
    }

    fn open_palette(&mut self, cx: &mut Context<Self>) {
        let defaults = sh1ft_config::Config::default();
        let state = cx.try_global::<ConfigState>();
        let config = state.map_or(&defaults, |s| &s.config);
        let problems = state.map_or(0, |s| s.problems.len());
        let keymap = KeymapView::from_config(config);
        let entries = palette::entries(&self.workspace, &keymap, problems);
        self.palette = Some(Shown::Commands(PaletteState::new(entries)));
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.refocus(window, cx);
            cx.notify();
        }
    }

    /// The focus back on the terminal in front, or the window without one.
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selected_view() {
            Some(view) => view.read(cx).focus_handle().focus(window),
            None => self.focus.focus(window),
        }
    }

    /// While the palette is open every key is its own: none reaches the pane.
    fn palette_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let key = &event.keystroke;
        let m = key.modifiers;
        let Some(Shown::Commands(p)) = self.palette.as_mut() else {
            if key.key == "escape" || key.key == "enter" {
                self.close_palette(window, cx);
            }
            return;
        };
        match key.key.as_str() {
            "escape" => return self.close_palette(window, cx),
            "enter" => {
                let chosen = p.chosen().cloned();
                self.palette = None;
                self.refocus(window, cx);
                if let Some(entry) = chosen {
                    self.run_entry(entry, window, cx);
                }
                cx.notify();
                return;
            }
            "up" => p.move_by(-1),
            "down" => p.move_by(1),
            "p" if m.control => p.move_by(-1),
            "n" if m.control => p.move_by(1),
            "backspace" => p.backspace(),
            "space" if !(m.control || m.alt || m.platform) => p.type_text(" "),
            _ if !(m.control || m.platform) => {
                let typed = key
                    .key_char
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
                    });
                if let Some(text) = typed {
                    p.type_text(&text);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn run_entry(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        match entry {
            Entry::Action {
                run: Command::Action(action),
                ..
            } => window.dispatch_action(action, cx),
            Entry::Action {
                run: Command::Text(text),
                ..
            } => self.send_text(&text, cx),
            Entry::Tab { id, .. } => {
                let index = self.workspace.tabs.iter().position(|t| t.id == id);
                if let Some(i) = index {
                    self.select_index(i, window, cx);
                }
            }
            Entry::OpenConfig => open_config(cx),
            Entry::Problems(_) => self.show_problems(cx),
        }
    }

    /// The prefix machine sees every key the keymap did not bind, before the focused pane: GPUI
    /// runs a bound key's action first.
    fn prefix_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm.is_some() {
            self.confirm_key(event, window, cx);
            return;
        }
        if self.palette.is_some() {
            self.palette_key(event, window, cx);
            return;
        }
        let Some(prefix) = self.prefix.as_mut() else {
            return;
        };
        let was_pending = prefix.is_pending();
        let outcome = prefix.on_key(&event.keystroke, Instant::now());
        let now_pending = prefix.is_pending();
        match outcome {
            PrefixOutcome::PassThrough => {}
            PrefixOutcome::Consumed => cx.stop_propagation(),
            PrefixOutcome::Run(Command::Action(action)) => {
                cx.stop_propagation();
                window.dispatch_action(action, cx);
            }
            PrefixOutcome::Run(Command::Text(text)) => {
                cx.stop_propagation();
                self.send_text(&text, cx);
            }
            PrefixOutcome::SendPrefix => {
                cx.stop_propagation();
                // The key as typed: it carries the character a printable prefix types.
                if let Some(view) = self.selected_view() {
                    view.update(cx, |view, cx| view.send_keystroke(&event.keystroke, cx));
                }
            }
        }
        if was_pending != now_pending {
            cx.notify();
        }
    }

    fn send_text(&self, text: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.selected_view() {
            view.update(cx, |view, cx| view.send_text(text, cx));
        }
    }

    pub fn view(&self, address: &str) -> Option<&Entity<TerminalView>> {
        self.views.get(address)
    }

    /// The selected tab's area, from the center's top left corner.
    pub(crate) fn center_area(&self) -> Rect {
        Rect {
            x: 0.,
            y: 0.,
            w: f32::from(self.center.width),
            h: f32::from(self.center.height),
        }
    }

    /// Where a pane lies in its tab: the whole center when it is zoomed.
    fn pane_area(&self, address: &str) -> Option<Rect> {
        let tab = self.workspace.tab_of(address)?;
        let area = self.center_area();
        if tab.zoomed && tab.focused == address {
            return Some(area);
        }
        tab.layout
            .rects(area)
            .into_iter()
            .find(|(a, _)| a == address)
            .map(|(_, r)| r)
    }

    /// A pane's bounds in the window, as last laid out.
    pub fn pane_rect(&self, address: &str) -> Option<Bounds<Pixels>> {
        let r = self.pane_area(address)?;
        Some(Bounds::new(
            point(px(sidebar::WIDTH + r.x), px(theme::HEADER + r.y)),
            size(px(r.w), px(r.h)),
        ))
    }

    pub fn has_view(&self, address: &str) -> bool {
        self.views.contains_key(address)
    }

    pub fn selected_view(&self) -> Option<&Entity<TerminalView>> {
        self.views.get(self.workspace.focused_address()?)
    }

    fn on_event(
        &mut self,
        generation: u64,
        event: &sh1ft_hc::CoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        if *event == sh1ft_hc::CoreEvent::Closed {
            return self.core_lost(generation, window, cx);
        }
        let before = self.saved_state();
        for effect in self.workspace.apply(event) {
            match effect {
                Effect::Remove(address) => {
                    let client = self.client.clone();
                    cx.background_spawn(async move {
                        let _ = client.rm(&address).await;
                    })
                    .detach();
                }
                Effect::Attach(address) => self.attach(&address, window, cx),
                // The view keeps its last screen until the new stream repaints it.
                Effect::Detach(_) => {}
            }
        }
        // A pane gone for any reason (finished, removed, stale) takes its view along.
        let ws = &self.workspace;
        self.views.retain(|address, _| ws.pane(address).is_some());
        self.watches.retain(|address, _| ws.pane(address).is_some());
        if matches!(event, sh1ft_hc::CoreEvent::Snapshot(_)) && !self.snapshot_seen {
            self.snapshot_seen = true;
            if self.settings.first_shell && self.workspace.panes.is_empty() {
                self.run_shell(None, window, cx);
            }
        }
        let appeared: Vec<String> = self
            .pending
            .iter()
            .filter(|a| self.workspace.pane(a).is_some())
            .cloned()
            .collect();
        for address in appeared {
            self.pending.remove(&address);
            self.workspace.focus(&address);
        }
        self.after_change(before, window, cx);
    }

    /// What `ui.json` keeps.
    fn saved_state(&self) -> Saved {
        self.workspace.saved()
    }

    /// Gives the selected tab's panes their views, focuses the focused one, dims the others,
    /// saves what changed, redraws.
    fn after_change(&mut self, before: Saved, window: &mut Window, cx: &mut Context<Self>) {
        let viewless: Vec<String> = self
            .workspace
            .selected_tab()
            .map(|tab| {
                tab.layout
                    .leaves()
                    .into_iter()
                    .filter(|a| {
                        self.workspace
                            .pane(a)
                            .is_some_and(|p| p.live && p.view == ViewState::None)
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        for address in viewless {
            self.attach(&address, window, cx);
        }
        self.update_dims(cx);
        // Only a change of pane moves the keyboard focus: a core event leaves it where it is. A
        // removed view held the focus: the window takes it so its keys still work.
        let focused = self.workspace.focused_address().map(str::to_owned);
        if focused != self.last_focused {
            self.refocus(window, cx);
            self.last_focused = focused;
        }
        if self.saved_state() != before
            && let Some(path) = &self.settings.ui_path
        {
            let _ = self.workspace.save(path);
        }
        cx.notify();
    }

    /// Dims the selected tab's panes but the focused one; a lone pane never dims.
    fn update_dims(&self, cx: &mut Context<Self>) {
        let tab = self.workspace.selected_tab();
        let split = tab.is_some_and(|t| !t.zoomed && t.layout.leaves().len() > 1);
        for (address, view) in &self.views {
            let dimmed =
                split && tab.is_some_and(|t| t.focused != *address && t.layout.contains(address));
            view.update(cx, |view, cx| view.set_dimmed(dimmed, cx));
        }
    }

    /// Opens a stream for `address` and gives it a view, reusing none: the core repaints the
    /// screen and its scrollback on attach.
    fn attach(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.set_view(address, ViewState::Attached);
        let client = self.client.clone();
        // The size the view will get, so the program is not squeezed to a default and back.
        self.center = center_of(window);
        let area = self.pane_area(address).unwrap_or(self.center_area());
        let (cols, rows) = sh1ft_term::grid_for(size(px(area.w), px(area.h)), window, cx);
        let request = AttachRequest {
            terminal: address.to_owned(),
            cols,
            rows,
            history: SCROLLBACK as u32,
        };
        let address = address.to_owned();
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let stream = client.attach(request).await;
            let _ = this.update_in(cx, |w, window, cx| {
                // A stream from a core that went away meanwhile: the reconnection attaches again.
                if w.generation != generation {
                    return;
                }
                match stream {
                    Ok(stream) => w.show(&address, stream, window, cx),
                    Err(_) => w.workspace.set_view(&address, ViewState::Detached),
                }
            });
        })
        .detach();
    }

    fn show(&mut self, address: &str, stream: Stream, window: &mut Window, cx: &mut Context<Self>) {
        // The pane went away while the attach ran: dropping the stream closes it.
        if self.workspace.pane(address).is_none() {
            return;
        }
        let io = term_io(stream, cx);
        let view = cx.new(|cx| TerminalView::new(io, SCROLLBACK, view_options(cx), cx));
        let watched = address.to_owned();
        let subscription = cx.subscribe(&view, move |w, view, event, cx| {
            if let TerminalEvent::ConfirmPaste(text) = event {
                w.confirm = Some((view, text.clone()));
                cx.notify();
                return;
            }
            // The stream ended while the terminal lives on (its program was lost): wait for the
            // core's `restarted`, whose Attach replaces this view.
            if *event == TerminalEvent::Closed
                && w.views.get(&watched) == Some(&view)
                && w.workspace.pane(&watched).is_some()
            {
                w.workspace.set_view(&watched, ViewState::Detached);
            }
        });
        self.watches.insert(address.to_owned(), subscription);
        if self.workspace.focused_address() == Some(address) {
            view.read(cx).focus_handle().focus(window);
        }
        self.views.insert(address.to_owned(), view);
        self.update_dims(cx);
        cx.notify();
    }

    /// Selects the terminal a `terminal.run` reply names, or waits for its `created` event.
    pub fn adopt(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.pane(address).is_some() {
            // Selected now: an older tab still on its way must not take it back.
            self.pending.clear();
            self.select_address(address, window, cx);
        } else {
            self.pending.insert(address.to_string());
        }
    }

    /// Another new tab already adopted sits right of `address`'s tab: it keeps the selection.
    fn adopted_further_right(&self, address: &str) -> bool {
        let index = |a: &str| {
            let tab = self.workspace.tab_of(a)?;
            self.workspace.tabs.iter().position(|t| t.id == tab.id)
        };
        let Some(adopted) = self.adopted.as_deref().filter(|a| *a != address) else {
            return false;
        };
        match (index(adopted), index(address)) {
            (Some(a), Some(b)) => a > b,
            // Still on its way: its tab will open last.
            (None, _) => self.pending.contains(adopted),
            (Some(_), None) => false,
        }
    }

    /// Starts a login shell in the focused pane's folder (else home): in a new tab, or beside the
    /// focused pane when `split` says how. Focused once it exists.
    pub(crate) fn run_shell(
        &mut self,
        split: Option<Dir>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self
            .workspace
            .focused_pane()
            .and_then(|p| p.cwd.clone())
            .unwrap_or_else(|| self.settings.home.clone());
        let request = RunRequest {
            argv: vec![self.settings.shell.clone(), "-l".into()],
            cwd: Some(cwd),
            env: BTreeMap::from([("SH1FT_TERMINAL".into(), "1".into())]),
            labels: BTreeMap::from([(LABEL.into(), "1".into())]),
            keep: true,
            ..RunRequest::default()
        };
        let client = self.client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(info) = client.run(request).await else {
                return;
            };
            let _ = this.update_in(cx, |w, window, cx| match split {
                Some(dir) => w.select_with(window, cx, |ws| ws.split_focused(dir, &info.address)),
                None if w.adopted_further_right(&info.address) => {}
                None => {
                    w.adopted = Some(info.address.clone());
                    w.adopt(&info.address, window, cx);
                }
            });
        })
        .detach();
    }

    fn close_pane(&mut self, _: &ClosePane, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(address) = self.workspace.focused_address().map(str::to_owned) {
            self.close_address(&address, cx);
        }
    }

    fn close_tab(&mut self, _: &CloseTab, _window: &mut Window, cx: &mut Context<Self>) {
        let addresses: Vec<String> = self
            .workspace
            .selected_tab()
            .map(|t| t.layout.leaves().into_iter().map(str::to_owned).collect())
            .unwrap_or_default();
        for address in addresses {
            self.close_address(&address, cx);
        }
    }

    fn focus_dir(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.center_area();
        self.select_with(window, cx, |ws| ws.focus_dir(dir, area));
    }

    fn resize(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.center_area();
        let min = min_pane(window, cx);
        self.select_with(window, cx, |ws| {
            ws.resize_focused(dir, area, min);
        });
    }

    pub(crate) fn start_drag(&mut self, drag: DividerDrag) {
        self.dragging = Some(drag);
    }

    /// Follows the mouse while a divider is held; the button up (seen here or on the next move)
    /// ends the drag and saves the layout.
    fn drag_to(
        &mut self,
        position: Point<Pixels>,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.dragging.clone() else {
            return;
        };
        if !held {
            self.end_drag();
            return;
        }
        let x = f32::from(position.x) - sidebar::WIDTH;
        let y = f32::from(position.y) - theme::HEADER;
        let area = self.center_area();
        let min = min_pane(window, cx);
        if let Some(tab) = self.workspace.tab_mut(drag.tab)
            && tab
                .layout
                .set_ratio(&drag.path, drag.ratio_at(x, y), area, min)
        {
            cx.notify();
        }
    }

    fn end_drag(&mut self) {
        if self.dragging.take().is_some()
            && let Some(path) = &self.settings.ui_path
        {
            let _ = self.workspace.save(path);
        }
    }

    /// Kills a terminal; its tab goes on `finished`.
    pub(crate) fn close_address(&mut self, address: &str, cx: &mut Context<Self>) {
        let address = address.to_owned();
        let client = self.client.clone();
        // The tab goes on `finished`, which also removes the terminal.
        cx.background_spawn(async move {
            let _ = client.kill(&address).await;
        })
        .detach();
    }

    fn select_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        select: impl FnOnce(&mut Workspace),
    ) {
        let before = self.saved_state();
        select(&mut self.workspace);
        self.after_change(before, window, cx);
    }

    fn select_index(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select_with(window, cx, |ws| ws.select_index(i));
    }

    pub(crate) fn select_address(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_with(window, cx, |ws| ws.focus(address));
    }
}

/// Follows the core's events on `client`; the end of the stream means the core went away.
fn subscribe(
    client: &Client,
    generation: u64,
    window: &mut Window,
    cx: &mut Context<WorkspaceWindow>,
) {
    let events = client.clone();
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(mut stream) = events.subscribe(SubscribeFilter::default()).await {
            while let Some(event) = stream.events.next().await {
                let alive = this.update_in(cx, |w, window, cx| {
                    w.on_event(generation, &event, window, cx)
                });
                if alive.is_err() {
                    return;
                }
            }
        }
        let _ = this.update_in(cx, |w, window, cx| w.core_lost(generation, window, cx));
    })
    .detach();
}

/// The program's side of a view, over an attach stream: output forwarded, input written back.
fn term_io(mut stream: Stream, cx: &mut Context<WorkspaceWindow>) -> TermIo {
    let (tx, rx) = mpsc::unbounded();
    let mut events = std::mem::replace(&mut stream.output, mpsc::unbounded().1);
    cx.background_spawn(async move {
        while let Some(event) = events.next().await {
            match event {
                StreamEvent::Data(bytes) => {
                    if tx.unbounded_send(bytes).is_err() {
                        break;
                    }
                }
                StreamEvent::Closed(_) => break,
            }
        }
    })
    .detach();
    let input = Box::new(move |input: TermInput| match input {
        TermInput::Data(bytes) => stream.write(&bytes),
        TermInput::Automatic(bytes) => stream.write_automatic(&bytes),
        TermInput::Resize { cols, rows } => stream.resize(cols, rows),
        TermInput::Consumed(n) => stream.credit(n),
        TermInput::Focus(focused) => stream.focus(focused),
    });
    TermIo { output: rx, input }
}

impl Focusable for WorkspaceWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkspaceWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::current(cx);
        let title = self
            .workspace
            .focused_pane()
            .map(|pane| crate::workspace::display_title(pane, None))
            .unwrap_or_default();
        self.center = center_of(window);
        // A held paste belongs to the terminal in front: another tab or a closed pane drops it.
        if let Some((view, _)) = &self.confirm
            && self.selected_view() != Some(view)
        {
            self.confirm = None;
        }
        let area = self.center_area();
        let body = match self.workspace.selected_tab() {
            Some(tab) => panes::body(self, tab, area, &c, cx),
            None => div()
                .id("panes")
                .flex_1()
                .bg(c.glass)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.muted)
                .child("Press ⌘T to open a terminal"),
        };
        let center = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                // The window drags from this band; it names what the terminal shows.
                div()
                    .flex_none()
                    .h(px(theme::HEADER))
                    .bg(c.glass)
                    .px(px(theme::ROW_INSET + 4.))
                    .flex()
                    .items_center()
                    .text_size(px(theme::TEXT_BODY))
                    .text_color(c.muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title)
                    .children(self.notice(cx).map(|notice| {
                        let problems = self.reconnecting.is_none();
                        div()
                            .id("notice")
                            .ml_auto()
                            .pl(px(12.))
                            .text_color(c.accent)
                            .when(problems, |d| {
                                d.cursor_pointer().on_click(cx.listener(|w, _, _, cx| {
                                    w.show_problems(cx);
                                }))
                            })
                            .child(notice)
                    })),
            )
            .child(body);
        let pulse = self.update_pulse(window.is_window_active(), cx);
        div()
            .id("workspace")
            .track_focus(&self.focus)
            .key_context("Workspace")
            .on_action(cx.listener(|w, _: &NewTab, window, cx| w.run_shell(None, window, cx)))
            .on_action(
                cx.listener(|w, _: &SplitRight, window, cx| {
                    w.run_shell(Some(Dir::Row), window, cx)
                }),
            )
            .on_action(cx.listener(|w, _: &SplitDown, window, cx| {
                w.run_shell(Some(Dir::Column), window, cx)
            }))
            .on_action(cx.listener(Self::close_pane))
            .on_action(cx.listener(Self::close_tab))
            .on_action(
                cx.listener(|w, _: &FocusLeft, window, cx| {
                    w.focus_dir(Direction::Left, window, cx)
                }),
            )
            .on_action(
                cx.listener(|w, _: &FocusDown, window, cx| {
                    w.focus_dir(Direction::Down, window, cx)
                }),
            )
            .on_action(
                cx.listener(|w, _: &FocusUp, window, cx| w.focus_dir(Direction::Up, window, cx)),
            )
            .on_action(cx.listener(|w, _: &FocusRight, window, cx| {
                w.focus_dir(Direction::Right, window, cx)
            }))
            .on_action(
                cx.listener(|w, _: &ResizeLeft, window, cx| w.resize(Direction::Left, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeDown, window, cx| w.resize(Direction::Down, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeUp, window, cx| w.resize(Direction::Up, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeRight, window, cx| {
                    w.resize(Direction::Right, window, cx)
                }),
            )
            .on_action(cx.listener(|w, _: &Zoom, window, cx| {
                w.select_with(window, cx, Workspace::toggle_zoom)
            }))
            .capture_key_down(cx.listener(Self::prefix_key))
            .on_action(cx.listener(|w, text: &SendText, _, cx| w.send_text(&text.0, cx)))
            .on_action(cx.listener(|w, _: &CopyMode, _, cx| {
                if let Some(view) = w.selected_view().cloned() {
                    view.update(cx, |view, cx| view.enter_copy_mode(cx));
                }
            }))
            .on_action(cx.listener(|w, _: &Search, _, cx| {
                if let Some(view) = w.selected_view().cloned() {
                    view.update(cx, |view, cx| view.open_search(cx));
                }
            }))
            .on_action(
                cx.listener(|w, goto: &GotoTab, window, cx| w.select_index(goto.0, window, cx)),
            )
            .on_action(cx.listener(|w, _: &Palette, _, cx| w.open_palette(cx)))
            .on_action(cx.listener(|_, _: &OpenConfig, _, cx| open_config(cx)))
            .on_mouse_move(cx.listener(|w, e: &MouseMoveEvent, window, cx| {
                w.drag_to(e.position, e.dragging(), window, cx)
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|w, _, _, _| w.end_drag()))
            .on_action(cx.listener(|w, _: &NextTab, window, cx| {
                w.select_with(window, cx, Workspace::select_next)
            }))
            .on_action(cx.listener(|w, _: &PrevTab, window, cx| {
                w.select_with(window, cx, Workspace::select_prev)
            }))
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .text_color(c.text)
            .child(sidebar::sidebar(&self.workspace, pulse, cx))
            .child(center)
            .children(self.palette.as_ref().map(|p| palette::overlay(p, &c, cx)))
            .children(
                self.confirm
                    .as_ref()
                    .map(|(_, text)| paste_dialog(text, &c, cx)),
            )
    }
}

/// Opens sh1ft's config file in the default editor, created first when missing.
fn open_config(cx: &mut App) {
    let path = cx.try_global::<ConfigState>().map_or_else(
        || {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            let xdg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
            sh1ft_config::Sources::for_home(&home, xdg.as_deref()).sh1ft
        },
        |s| s.sources.sh1ft.clone(),
    );
    if palette::ensure_config_file(&path).is_ok() {
        cx.open_url(&palette::file_url(&path));
    }
}

/// The terminal options from the config, the defaults without one.
fn view_options(cx: &App) -> ViewOptions {
    let config = cx.try_global::<ConfigState>().map(|state| &state.config);
    let defaults = sh1ft_config::Config::default();
    let config = config.unwrap_or(&defaults);
    ViewOptions {
        copy_on_select: config.copy_on_select != sh1ft_config::CopyOnSelect::Off,
        clipboard_write: config.clipboard_write,
        paste_protection: config.paste_protection,
    }
}

/// Lines of a held paste shown in its dialog.
const PREVIEW_LINES: usize = 5;

/// The question over a risky paste: what it holds, Paste or Cancel.
fn paste_dialog(text: &str, c: &theme::Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let lines = text.lines().count().max(1);
    let mut preview: Vec<String> = text
        .lines()
        .take(PREVIEW_LINES)
        .map(str::to_owned)
        .collect();
    if lines > PREVIEW_LINES {
        preview.push(format!("… {} more", lines - PREVIEW_LINES));
    }
    let button = |id: &'static str, label: &'static str, primary: bool| {
        div()
            .id(id)
            .px(px(10.))
            .py(px(4.))
            .rounded(px(theme::CHIP_RADIUS))
            .text_size(px(theme::TEXT_BODY))
            .when(primary, |b| b.bg(c.accent).text_color(c.glass.opacity(1.)))
            .when(!primary, |b| b.bg(c.hover).text_color(c.text))
            .cursor_pointer()
            .child(label)
    };
    let backdrop = gpui::hsla(0., 0., 0., 0.25);
    div()
        .absolute()
        .inset_0()
        // Modal: no click reaches the panes behind.
        .occlude()
        .bg(backdrop)
        .flex()
        .items_center()
        .justify_center()
        .child(
            theme::overlay(c)
                .w(px(440.))
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(theme::TEXT_BODY))
                        .text_color(c.text)
                        .child(format!("Paste {lines} lines?")),
                )
                .child(
                    div()
                        .text_size(px(theme::TEXT_XS))
                        .text_color(c.muted)
                        .child("The program did not ask for bracketed paste: each line runs as if typed."),
                )
                .child(
                    div()
                        .p(px(8.))
                        .rounded(px(theme::CHIP_RADIUS))
                        .bg(c.surface)
                        .text_size(px(theme::TEXT_XS))
                        .text_color(c.muted)
                        .flex()
                        .flex_col()
                        .children(preview.into_iter().map(|line| {
                            div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(line)
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("paste-cancel", "Cancel  ⎋", false).on_click(
                            cx.listener(|w, _, window, cx| w.answer_paste(false, window, cx)),
                        ))
                        .child(button("paste-accept", "Paste  ⏎", true).on_click(
                            cx.listener(|w, _, window, cx| w.answer_paste(true, window, cx)),
                        )),
                ),
        )
}
