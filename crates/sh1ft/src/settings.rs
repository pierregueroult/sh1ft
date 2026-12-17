//! The settings window: an Integrations section listing the agents sh1ft knows, whether each is
//! installed, whether its version reports status by itself and whether its sh1ft context hook is
//! set up; then a GitLab section listing the hosts sh1ft holds a token for (never the token), each
//! with a remove control.

use std::collections::HashMap;
use std::ffi::OsString;

use gpui::{
    App, Bounds, Context, FocusHandle, Global, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, div, prelude::*, px, size,
};
use sh1ft_agents::hooks::{self, HookAgent};
use sh1ft_agents::{AgentSpec, IntegrationState, detect, registry, state};

use crate::api::mr::ForgeTokens;
use crate::window::{ClosePane, OpenSettings};

/// The `PATH` agents are looked up in: the login shell's once known, else the app's.
pub struct AgentPath(pub OsString);

impl Global for AgentPath {}

/// The login environment's variables that say where agents keep their config: `HOME`,
/// `CLAUDE_CONFIG_DIR`, `CODEX_HOME`.
pub struct AgentEnv(pub HashMap<String, String>);

impl Global for AgentEnv {}

impl AgentEnv {
    const KEYS: [&str; 3] = ["HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME"];

    pub fn from_login(env: &HashMap<String, String>) -> AgentEnv {
        AgentEnv(
            Self::KEYS
                .iter()
                .filter_map(|k| env.get(*k).map(|v| ((*k).to_owned(), v.clone())))
                .collect(),
        )
    }

    /// The app's own, before the login shell answered.
    fn from_app() -> AgentEnv {
        AgentEnv(
            Self::KEYS
                .iter()
                .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_owned(), v)))
                .collect(),
        )
    }
}

/// Whether an agent's user config runs `sh1ft context` at session start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookState {
    /// sh1ft has no hook for this agent.
    Unsupported,
    NotSetUp,
    SetUp,
    /// The config cannot be read or changed: why.
    Broken(String),
}

/// The one open settings window, if any.
struct OpenWindow(WindowHandle<SettingsWindow>);

impl Global for OpenWindow {}

pub struct SettingsWindow {
    path: OsString,
    /// Where agents keep their config.
    env: HashMap<String, String>,
    /// One entry per registry agent; `None` while its check runs.
    states: Vec<Option<IntegrationState>>,
    /// One entry per registry agent; `None` while it is read or changed.
    hooks: Vec<Option<HookState>>,
    /// Bumped on each check, so results from an older one are dropped.
    generation: u64,
    /// The hosts with a GitLab token; `None` while they are read, or without a store.
    hosts: Option<Vec<String>>,
    /// Why the last removal failed.
    gitlab_problem: Option<String>,
    focus: FocusHandle,
}

impl SettingsWindow {
    pub fn new(
        path: OsString,
        env: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) -> SettingsWindow {
        let mut settings = SettingsWindow {
            path,
            env,
            states: Vec::new(),
            hooks: Vec::new(),
            generation: 0,
            hosts: None,
            gitlab_problem: None,
            focus: cx.focus_handle(),
        };
        settings.check(cx);
        settings.read_hosts(cx);
        settings
    }

    /// The hosts with a GitLab token, as last read.
    pub fn hosts(&self) -> Option<&[String]> {
        self.hosts.as_deref()
    }

    /// Lists the store's hosts off the UI thread (the Keychain answers attributes only, never a
    /// token).
    fn read_hosts(&mut self, cx: &mut Context<Self>) {
        let Some(store) = cx.try_global::<ForgeTokens>().map(|t| t.0.clone()) else {
            return;
        };
        let hosts = cx.background_spawn(async move { store.hosts() });
        cx.spawn(async move |this, cx| {
            let hosts = hosts.await;
            let _ = this.update(cx, |settings, cx| {
                settings.hosts = Some(hosts);
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets `host`'s token, then lists the hosts again.
    fn remove_host(&mut self, host: String, cx: &mut Context<Self>) {
        let Some(store) = cx.try_global::<ForgeTokens>().map(|t| t.0.clone()) else {
            return;
        };
        let removed = cx.background_spawn(async move {
            store
                .remove(&host)
                .map_err(|e| format!("The token for {host} was not removed: {e}"))
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            let _ = this.update(cx, |settings, cx| {
                settings.gitlab_problem = removed.err();
                settings.read_hosts(cx);
            });
        })
        .detach();
    }

    fn gitlab_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = crate::theme::current(cx);
        let rows: Vec<_> = self
            .hosts
            .iter()
            .flatten()
            .enumerate()
            .map(|(i, host)| {
                let removed = host.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(c.hairline)
                    .child(div().text_color(c.text).child(host.clone()))
                    .child(
                        div()
                            .id(("remove-token", i))
                            .text_sm()
                            .text_color(c.accent)
                            .cursor_pointer()
                            .child("Remove")
                            .on_click(cx.listener(move |settings, _, _, cx| {
                                settings.remove_host(removed.clone(), cx)
                            })),
                    )
            })
            .collect();
        let empty = match &self.hosts {
            None => Some("Reading…"),
            Some(hosts) if hosts.is_empty() => Some("No token yet."),
            Some(_) => None,
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .text_color(c.text)
                    .child("GitLab"),
            )
            .child(div().px_4().pb_2().text_sm().text_color(c.muted).child(
                "Merge requests use a personal access token with the api scope, kept in the \
                 Keychain per host. Add one from the command palette: Add GitLab token.",
            ))
            .children(rows)
            .children(empty.map(|text| {
                div()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .text_color(c.muted)
                    .child(text)
            }))
            .child(
                div()
                    .id("add-token")
                    .px_4()
                    .py_2()
                    .text_sm()
                    .text_color(c.accent)
                    .cursor_pointer()
                    .child("Add a token…")
                    .on_click(cx.listener(|_, _, _, cx| cx.defer(open_token_input))),
            )
            .children(self.gitlab_problem.clone().map(|problem| {
                div()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .text_color(c.muted)
                    .child(problem)
            }))
    }

    /// Each agent's name and status line, in registry order.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        registry()
            .iter()
            .zip(&self.states)
            .map(|(spec, state)| (spec.name, status_line(state.as_ref())))
            .collect()
    }

    /// Each agent's hook line, in registry order: empty when the agent is not installed or has
    /// no hook.
    pub fn hook_lines(&self) -> Vec<String> {
        registry()
            .iter()
            .enumerate()
            .map(|(i, spec)| {
                match self.states.get(i).and_then(Option::as_ref) {
                    None => return CHECKING.to_owned(),
                    Some(IntegrationState::NotInstalled) => return String::new(),
                    Some(_) => {}
                }
                hook_line(spec, self.hooks.get(i).and_then(Option::as_ref))
            })
            .collect()
    }

    /// Runs every agent's `--version` and reads its hook off the UI thread, all at once (each
    /// may take up to 2 s).
    fn check(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.states = vec![None; registry().len()];
        self.hooks = vec![None; registry().len()];
        for (i, spec) in registry().iter().enumerate() {
            let path = self.path.clone();
            let env = self.env.clone();
            let found = cx.background_spawn(async move {
                (state(spec, &detect(spec, &path)), hook_state(spec, &env))
            });
            cx.spawn(async move |this, cx| {
                let (found, hook) = found.await;
                let _ = this.update(cx, |settings, cx| {
                    if settings.generation == generation {
                        settings.states[i] = Some(found);
                        settings.hooks[i] = Some(hook);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Adds agent `i`'s hook to its config, when it is not set up.
    pub fn set_up_hook(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.hooks.get(i) == Some(&Some(HookState::NotSetUp)) {
            self.change_hook(i, true, cx);
        }
    }

    /// Takes agent `i`'s hook out of its config, when it is set up.
    pub fn remove_hook(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.hooks.get(i) == Some(&Some(HookState::SetUp)) {
            self.change_hook(i, false, cx);
        }
    }

    /// Writes the change off the UI thread, then reads the file again for the line.
    fn change_hook(&mut self, i: usize, add: bool, cx: &mut Context<Self>) {
        let Some(spec) = registry().get(i) else {
            return;
        };
        let Some(agent) = HookAgent::for_id(spec.id) else {
            return;
        };
        let generation = self.generation;
        let env = self.env.clone();
        self.hooks[i] = None;
        let done = cx.background_spawn(async move {
            let Some(file) = hooks::config_file(agent, &env) else {
                return HookState::Broken(NO_HOME.into());
            };
            let changed = if add {
                hooks::set_up(&file, agent)
            } else {
                hooks::remove(&file)
            };
            match changed {
                Ok(()) => hook_state(spec, &env),
                Err(error) => HookState::Broken(error.to_string()),
            }
        });
        cx.spawn(async move |this, cx| {
            let state = done.await;
            let _ = this.update(cx, |settings, cx| {
                if settings.generation == generation {
                    settings.hooks[i] = Some(state);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn reopen(
        &mut self,
        path: OsString,
        env: HashMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path = path;
        self.env = env;
        self.check(cx);
        self.read_hosts(cx);
        window.activate_window();
    }

    fn close(&mut self, _: &ClosePane, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    /// The hook line of an installed agent sh1ft has a hook for, with its button.
    fn hook_row(&self, i: usize, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let line = self.hook_lines().get(i).cloned().unwrap_or_default();
        if line.is_empty() {
            return None;
        }
        let state = self.hooks.get(i).and_then(Option::as_ref);
        let c = crate::theme::current(cx);
        let line_color = match state {
            Some(HookState::SetUp) => c.status(Some("done")),
            Some(HookState::Broken(_)) => c.status(Some("blocked")),
            _ => c.muted,
        };
        let button = match state {
            Some(HookState::NotSetUp) => Some(("Set up", true)),
            Some(HookState::SetUp) => Some(("Remove", false)),
            _ => None,
        };
        Some(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .text_sm()
                .child(div().text_color(line_color).child(line))
                .children(button.map(|(label, add)| {
                    div()
                        .id(("hook-button", i))
                        .text_color(c.accent)
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            if add {
                                settings.set_up_hook(i, cx);
                            } else {
                                settings.remove_hook(i, cx);
                            }
                        }))
                })),
        )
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
        if let Some(hook) = self.hook_row(i, cx) {
            row = row.child(hook);
        }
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

const CHECKING: &str = "Checking…";
const NO_HOME: &str = "no home folder in the login environment";

/// Reads where agent `spec`'s hook stands.
fn hook_state(spec: &AgentSpec, env: &HashMap<String, String>) -> HookState {
    let Some(agent) = HookAgent::for_id(spec.id) else {
        return HookState::Unsupported;
    };
    let Some(file) = hooks::config_file(agent, env) else {
        return HookState::Broken(NO_HOME.into());
    };
    match hooks::read(&file) {
        Ok(Some(doc)) if hooks::is_set_up(&doc) => HookState::SetUp,
        Ok(_) => HookState::NotSetUp,
        Err(error) => HookState::Broken(error.to_string()),
    }
}

/// What the page says about agent `spec`'s hook; `None` while it is read or changed.
pub fn hook_line(spec: &AgentSpec, state: Option<&HookState>) -> String {
    match state {
        None => CHECKING.into(),
        Some(HookState::Unsupported) => String::new(),
        Some(HookState::NotSetUp) => "sh1ft context: not set up".into(),
        Some(HookState::SetUp) if HookAgent::for_id(spec.id) == Some(HookAgent::Codex) => {
            "sh1ft context: set up. Approve it once in Codex with /hooks.".into()
        }
        Some(HookState::SetUp) => "sh1ft context: set up".into(),
        Some(HookState::Broken(why)) => format!("sh1ft context: {why}"),
    }
}

/// What the page says about an agent's status support; `None` while it is being checked.
pub fn status_line(state: Option<&IntegrationState>) -> String {
    match state {
        None => CHECKING.into(),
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

/// Lists the GitLab hosts again in the open settings window, if any (a token was just kept).
pub fn refresh_hosts(cx: &mut App) {
    if let Some(OpenWindow(handle)) = cx.try_global::<OpenWindow>() {
        let handle = *handle;
        let _ = handle.update(cx, |settings, _, cx| settings.read_hosts(cx));
    }
}

/// The palette's token input in the main window, brought to the front.
fn open_token_input(cx: &mut App) {
    for window in cx.windows() {
        let Some(root) = window.downcast::<crate::app::Root>() else {
            continue;
        };
        let workspace = root.read(cx).ok().and_then(|root| root.workspace());
        if let Some(workspace) = workspace {
            workspace.update(cx, |w, cx| w.open_token_input(cx));
            let _ = root.update(cx, |_, window, _| window.activate_window());
            return;
        }
    }
}

/// Opens the settings window, or brings the open one forward and checks the agents again.
pub fn open_settings(cx: &mut App) {
    let path = cx
        .try_global::<AgentPath>()
        .map(|p| p.0.clone())
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let env = cx
        .try_global::<AgentEnv>()
        .map_or_else(|| AgentEnv::from_app().0, |e| e.0.clone());
    if let Some(OpenWindow(handle)) = cx.try_global::<OpenWindow>() {
        let handle = *handle;
        let reopened = handle.update(cx, |settings, window, cx| {
            settings.reopen(path.clone(), env.clone(), window, cx)
        });
        if reopened.is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(560.), px(520.)), cx);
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
            let settings = SettingsWindow::new(path, env, cx);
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
            .id("settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .bg(c.window)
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
            .child(self.gitlab_section(cx))
    }
}
