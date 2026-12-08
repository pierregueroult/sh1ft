//! The settings window: one Integrations section listing the agents sh1ft knows, whether each is
//! installed and whether its version reports status by itself.

use std::ffi::OsString;

use gpui::{
    App, Bounds, Context, FocusHandle, Global, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, div, prelude::*, px, size,
};
use sh1ft_agents::{AgentSpec, IntegrationState, detect, registry, state};

use crate::window::{CloseTerminal, OpenSettings};

/// The `PATH` agents are looked up in: the login shell's once known, else the app's.
pub struct AgentPath(pub OsString);

impl Global for AgentPath {}

/// The one open settings window, if any.
struct OpenWindow(WindowHandle<SettingsWindow>);

impl Global for OpenWindow {}

pub struct SettingsWindow {
    path: OsString,
    /// One entry per registry agent; `None` while its check runs.
    states: Vec<Option<IntegrationState>>,
    /// Bumped on each check, so results from an older one are dropped.
    generation: u64,
    focus: FocusHandle,
}

impl SettingsWindow {
    pub fn new(path: OsString, cx: &mut Context<Self>) -> SettingsWindow {
        let mut settings = SettingsWindow {
            path,
            states: Vec::new(),
            generation: 0,
            focus: cx.focus_handle(),
        };
        settings.check(cx);
        settings
    }

    /// Each agent's name and status line, in registry order.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        registry()
            .iter()
            .zip(&self.states)
            .map(|(spec, state)| (spec.name, status_line(state.as_ref())))
            .collect()
    }

    /// Runs every agent's `--version` off the UI thread, all at once (each may take up to 2 s).
    fn check(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.states = vec![None; registry().len()];
        for (i, spec) in registry().iter().enumerate() {
            let path = self.path.clone();
            let found = cx.background_spawn(async move { state(spec, &detect(spec, &path)) });
            cx.spawn(async move |this, cx| {
                let found = found.await;
                let _ = this.update(cx, |settings, cx| {
                    if settings.generation == generation {
                        settings.states[i] = Some(found);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn reopen(&mut self, path: OsString, window: &mut Window, cx: &mut Context<Self>) {
        self.path = path;
        self.check(cx);
        window.activate_window();
    }

    fn close(&mut self, _: &CloseTerminal, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    fn row(&self, i: usize, spec: &'static AgentSpec, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.states.get(i).and_then(Option::as_ref);
        let installed = !matches!(state, Some(IntegrationState::NotInstalled));
        let line = status_line(state);
        let c = crate::theme::current(cx);
        let line_color = match state {
            Some(IntegrationState::Native { .. }) => c.status(Some("done")),
            Some(IntegrationState::NeedsUpdate { .. }) => c.status(Some("blocked")),
            _ => c.muted,
        };
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(c.hairline)
            .child(
                div()
                    .text_color(if installed { c.text } else { c.muted })
                    .child(spec.name),
            )
            .child(div().text_sm().text_color(line_color).child(line));
        if !installed {
            let hint = spec.install_hint;
            row = row.child(
                div()
                    .id(("install-hint", i))
                    .text_sm()
                    .text_color(c.accent)
                    .cursor_pointer()
                    .child(SharedString::from(hint))
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(hint))),
            );
        }
        row
    }
}

/// What the page says about an agent's status support; `None` while it is being checked.
pub fn status_line(state: Option<&IntegrationState>) -> String {
    match state {
        None => "Checking…".into(),
        Some(IntegrationState::NotInstalled) => "Not installed".into(),
        Some(IntegrationState::Native { version }) => {
            format!("Reports status natively (v{version})")
        }
        Some(IntegrationState::NeedsUpdate { version, min }) if version.is_empty() => {
            format!("Update to {min} for status")
        }
        Some(IntegrationState::NeedsUpdate { version, min }) => {
            format!("Update to {min} for status (v{version} installed)")
        }
    }
}

/// Registers the app-level `OpenSettings` handler. It runs once the key's dispatch is over: during
/// it the focused window is taken out of the app, so from the settings window itself
/// `WindowHandle::update` would fail and open a second one.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &OpenSettings, cx| cx.defer(open_settings));
}

/// Opens the settings window, or brings the open one forward and checks the agents again.
pub fn open_settings(cx: &mut App) {
    let path = cx
        .try_global::<AgentPath>()
        .map(|p| p.0.clone())
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    if let Some(OpenWindow(handle)) = cx.try_global::<OpenWindow>() {
        let handle = *handle;
        let reopened = handle.update(cx, |settings, window, cx| {
            settings.reopen(path.clone(), window, cx)
        });
        if reopened.is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(560.), px(360.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Settings".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let settings = SettingsWindow::new(path, cx);
            settings.focus.focus(window);
            settings
        })
    });
    if let Ok(handle) = opened {
        cx.set_global(OpenWindow(handle));
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = registry()
            .iter()
            .enumerate()
            .map(|(i, spec)| self.row(i, spec, cx).into_any_element())
            .collect();
        let c = crate::theme::current(cx);
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .text_size(px(crate::theme::TEXT_BODY))
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .text_color(c.text)
                    .child("Integrations"),
            )
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .text_sm()
                    .text_color(c.muted)
                    .child("Agents that report their status show it in the tab list."),
            )
            .children(rows)
    }
}
