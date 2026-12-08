//! The main window: the native tab list on the left, the selected terminal in the center.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyBinding, Render, Subscription, Window,
    actions, div, prelude::*, px,
};
use sh1ft_hc::{AttachRequest, Client, RunRequest, Stream, StreamEvent, SubscribeFilter};
use sh1ft_term::{TermInput, TermIo, TerminalEvent, TerminalView};

use crate::sidebar;
use crate::theme;
use crate::workspace::{Effect, LABEL, ViewState, Workspace};

/// Lines of scrollback kept by a view, and asked back from the core on attach.
const SCROLLBACK: usize = 10_000;

actions!(
    sh1ft,
    [
        NewTerminal,
        CloseTerminal,
        NextTab,
        PrevTab,
        OpenSettings,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTerminal, None),
        KeyBinding::new("cmd-w", CloseTerminal, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("cmd-shift-[", PrevTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevTab, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-1", SelectTab1, None),
        KeyBinding::new("cmd-2", SelectTab2, None),
        KeyBinding::new("cmd-3", SelectTab3, None),
        KeyBinding::new("cmd-4", SelectTab4, None),
        KeyBinding::new("cmd-5", SelectTab5, None),
        KeyBinding::new("cmd-6", SelectTab6, None),
        KeyBinding::new("cmd-7", SelectTab7, None),
        KeyBinding::new("cmd-8", SelectTab8, None),
        KeyBinding::new("cmd-9", SelectTab9, None),
    ]);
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
}

pub struct WorkspaceWindow {
    client: Client,
    workspace: Workspace,
    settings: WindowSettings,
    views: HashMap<String, Entity<TerminalView>>,
    /// A terminal this window asked for: selected as soon as its tab appears.
    pending: Option<String>,
    focus: FocusHandle,
    /// Each view's `Closed` watch, dropped with the view.
    watches: HashMap<String, Subscription>,
    /// The core's first snapshot was handled (it decides on the first shell).
    snapshot_seen: bool,
    /// The working dots' pulse step, and the timer advancing it while it runs.
    pulse_step: usize,
    pulsing: Option<gpui::Task<()>>,
}

impl WorkspaceWindow {
    pub fn new(
        client: Client,
        workspace: Workspace,
        settings: WindowSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceWindow {
        let events = client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(mut stream) = events.subscribe(SubscribeFilter::default()).await else {
                return;
            };
            while let Some(event) = stream.events.next().await {
                let alive = this.update_in(cx, |w, window, cx| w.on_event(&event, window, cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window);
        WorkspaceWindow {
            client,
            workspace,
            settings,
            views: HashMap::new(),
            pending: None,
            focus,
            watches: HashMap::new(),
            snapshot_seen: false,
            pulse_step: 0,
            pulsing: None,
        }
    }

    /// Runs the pulse timer only while the window is active and an agent works.
    fn update_pulse(&mut self, active: bool, cx: &mut Context<Self>) -> Option<usize> {
        let working = self
            .workspace
            .tabs
            .iter()
            .any(|t| t.status.as_ref().is_some_and(|s| s.state == "working"));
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

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn has_view(&self, address: &str) -> bool {
        self.views.contains_key(address)
    }

    pub fn selected_view(&self) -> Option<&Entity<TerminalView>> {
        self.views.get(self.workspace.selected.as_deref()?)
    }

    fn on_event(
        &mut self,
        event: &sh1ft_hc::CoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        // A tab gone for any reason (finished, removed, stale) takes its view along.
        let tabs = &self.workspace.tabs;
        self.views
            .retain(|address, _| tabs.iter().any(|t| &t.address == address));
        self.watches
            .retain(|address, _| tabs.iter().any(|t| &t.address == address));
        if matches!(event, sh1ft_hc::CoreEvent::Snapshot(_)) && !self.snapshot_seen {
            self.snapshot_seen = true;
            if self.settings.first_shell && self.workspace.tabs.is_empty() {
                self.run_shell(window, cx);
            }
        }
        if let Some(pending) = self.pending.clone()
            && self.workspace.tabs.iter().any(|t| t.address == pending)
        {
            self.pending = None;
            self.workspace.select(&pending);
        }
        self.after_change(before, window, cx);
    }

    /// Order and selection: what `ui.json` keeps.
    fn saved_state(&self) -> (Vec<String>, Option<String>) {
        let order = self
            .workspace
            .tabs
            .iter()
            .map(|t| t.address.clone())
            .collect();
        (order, self.workspace.selected.clone())
    }

    /// Gives the selected tab its view, focuses it, saves what changed, redraws.
    fn after_change(
        &mut self,
        before: (Vec<String>, Option<String>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(selected) = self.workspace.selected.clone() {
            let viewless = self
                .workspace
                .tabs
                .iter()
                .any(|t| t.address == selected && t.live && t.view == ViewState::None);
            if viewless {
                self.attach(&selected, window, cx);
            }
        }
        // A removed view held the focus: give it back to the window so its keys still work.
        match self.selected_view() {
            Some(view) => view.read(cx).focus_handle().focus(window),
            None => self.focus.focus(window),
        }
        if self.saved_state() != before
            && let Some(path) = &self.settings.ui_path
        {
            let _ = self.workspace.save(path);
        }
        cx.notify();
    }

    /// Opens a stream for `address` and gives it a view, reusing none: the core repaints the
    /// screen and its scrollback on attach.
    fn attach(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.set_view(address, ViewState::Attached);
        let client = self.client.clone();
        // The size the view will get, so the program is not squeezed to a default and back.
        let mut center = window.viewport_size();
        center.width -= px(sidebar::WIDTH);
        center.height -= px(theme::HEADER);
        let (cols, rows) = sh1ft_term::grid_for(center, window, cx);
        let request = AttachRequest {
            terminal: address.to_owned(),
            cols,
            rows,
            history: SCROLLBACK as u32,
        };
        let address = address.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let stream = client.attach(request).await;
            let _ = this.update_in(cx, |w, window, cx| match stream {
                Ok(stream) => w.show(&address, stream, window, cx),
                Err(_) => w.workspace.set_view(&address, ViewState::Detached),
            });
        })
        .detach();
    }

    fn show(&mut self, address: &str, stream: Stream, window: &mut Window, cx: &mut Context<Self>) {
        // The tab went away while the attach ran: dropping the stream closes it.
        if !self.workspace.tabs.iter().any(|t| t.address == address) {
            return;
        }
        let io = term_io(stream, cx);
        let view = cx.new(|cx| TerminalView::new(io, SCROLLBACK, cx));
        let watched = address.to_owned();
        let subscription = cx.subscribe(&view, move |w, view, event, _| {
            // The stream ended while the terminal lives on (its program was lost): wait for the
            // core's `restarted`, whose Attach replaces this view.
            if *event == TerminalEvent::Closed
                && w.views.get(&watched) == Some(&view)
                && w.workspace.tabs.iter().any(|t| t.address == watched)
            {
                w.workspace.set_view(&watched, ViewState::Detached);
            }
        });
        self.watches.insert(address.to_owned(), subscription);
        if self.workspace.selected.as_deref() == Some(address) {
            view.read(cx).focus_handle().focus(window);
        }
        self.views.insert(address.to_owned(), view);
        cx.notify();
    }

    /// Selects the terminal a `terminal.run` reply names, or waits for its `created` event.
    pub fn adopt(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.tabs.iter().any(|t| t.address == address) {
            self.select_address(address, window, cx);
        } else {
            self.pending = Some(address.to_string());
        }
    }

    fn new_terminal(&mut self, _: &NewTerminal, window: &mut Window, cx: &mut Context<Self>) {
        self.run_shell(window, cx);
    }

    /// Starts a login shell in the selected tab's folder (else home), selected once it exists.
    pub(crate) fn run_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self
            .workspace
            .selected
            .as_deref()
            .and_then(|s| self.workspace.tabs.iter().find(|t| t.address == s))
            .and_then(|t| t.cwd.clone())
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
            let _ = this.update_in(cx, |w, window, cx| w.adopt(&info.address, window, cx));
        })
        .detach();
    }

    fn close_terminal(&mut self, _: &CloseTerminal, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(address) = self.workspace.selected.clone() {
            self.close_address(&address, cx);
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
        self.select_with(window, cx, |ws| ws.select(address));
    }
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
            .selected
            .as_deref()
            .and_then(|s| self.workspace.tabs.iter().find(|t| t.address == s))
            .map(|tab| crate::workspace::display_title(tab, None))
            .unwrap_or_default();
        let body = match self.selected_view() {
            Some(view) => div().flex_1().min_h_0().child(view.clone()),
            None => div()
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
                    .child(title),
            )
            .child(body);
        let pulse = self.update_pulse(window.is_window_active(), cx);
        div()
            .id("workspace")
            .track_focus(&self.focus)
            .key_context("Workspace")
            .on_action(cx.listener(Self::new_terminal))
            .on_action(cx.listener(Self::close_terminal))
            .on_action(cx.listener(|w, _: &NextTab, window, cx| {
                w.select_with(window, cx, Workspace::select_next)
            }))
            .on_action(cx.listener(|w, _: &PrevTab, window, cx| {
                w.select_with(window, cx, Workspace::select_prev)
            }))
            .on_action(cx.listener(|w, _: &SelectTab1, window, cx| w.select_index(0, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab2, window, cx| w.select_index(1, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab3, window, cx| w.select_index(2, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab4, window, cx| w.select_index(3, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab5, window, cx| w.select_index(4, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab6, window, cx| w.select_index(5, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab7, window, cx| w.select_index(6, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab8, window, cx| w.select_index(7, window, cx)))
            .on_action(cx.listener(|w, _: &SelectTab9, window, cx| w.select_index(8, window, cx)))
            .size_full()
            .flex()
            .flex_row()
            .text_color(c.text)
            .child(sidebar::sidebar(&self.workspace, pulse, cx))
            .child(center)
    }
}
