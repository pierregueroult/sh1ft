//! The window's root: shown at once, it connects to the core in the background, then holds the
//! workspace (or says why it could not).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, Context, Entity, Window, div, prelude::*};

use crate::api::handlers::{ApiHandler, ApiServer, AppHandler, UI_QUEUE, UiRequest};
use crate::api::mr::{ForgeAccess, ForgeTokens};
use crate::api::server::{ServerHandle, serve};
use crate::api::shell_env::{ShellEnv, link_cli};
use crate::api::tokens::{self, ApiTokens, Tokens};
use crate::core::{CorePaths, ensure_core, hc_binary, login_env, run_dir, take_clean_quit};
use crate::diff::mr::Banner;
use crate::settings::AgentPath;
use crate::window::{CoreLaunch, WindowSettings, WorkspaceWindow};
use crate::workspace::Workspace;

enum State {
    Connecting,
    Failed(String),
    Ready(Entity<WorkspaceWindow>),
}

pub struct Root {
    state: State,
}

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Root {
        let connecting = cx.background_spawn(async {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            let env = login_env(PathBuf::from(&shell).as_path());
            let paths = CorePaths::for_user()?;
            // A clean quit stopped every terminal: there is nothing to reattach.
            let clean_quit = take_clean_quit(&run_dir(&paths));
            let bin = hc_binary()?;
            let client = ensure_core(&bin, &paths, &env).await?;
            let shell = env.get("SHELL").cloned().unwrap_or(shell);
            let home = env
                .get("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| paths.root.clone());
            let path = env.get("PATH").cloned();
            // The terminals the tokens may stand for: none after a clean quit; after a crash,
            // those the core still runs (unknown if it cannot say: all kept).
            let alive: Option<HashSet<String>> = if clean_quit {
                Some(HashSet::new())
            } else {
                client
                    .list(true)
                    .await
                    .ok()
                    .map(|list| list.into_iter().map(|t| t.address).collect())
            };
            let (shell_env, tokens) = pane_api(&run_dir(&paths), path.clone(), alive.as_ref());
            let (ui, requests) = smol::channel::bounded(UI_QUEUE);
            let forge = ForgeAccess::system();
            let forge_tokens = ForgeTokens(forge.store.clone());
            let handler = AppHandler::new(ui, tokens.0.clone(), forge);
            // Without the server the panes' `sh1ft` cannot connect, and says so; the terminals
            // still work, and the window says it once.
            let (server, server_error) = match serve(
                shell_env.socket.clone(),
                tokens.0.clone(),
                Arc::new(handler.clone()),
            ) {
                Ok(server) => (Some(server), None),
                Err(error) => (None, Some(error.to_string())),
            };
            let api = Api {
                shell_env,
                tokens,
                server,
                server_error,
                handler,
                forge_tokens,
                requests,
            };
            let core = CoreLaunch { bin, paths, env };
            anyhow::Ok((client, core, shell, home, path, clean_quit, api))
        });
        // macOS's light or dark is passed on: it picks the side unless the palette forced one
        // (`appearance::set_dark`). A config edited elsewhere applies when the window comes back
        // to the front.
        cx.observe_window_appearance(window, |_, window, cx| {
            crate::appearance::set_dark(cx, crate::appearance::is_dark(window.appearance()));
        })
        .detach();
        // A reload can turn the window translucent or opaque.
        cx.observe_global_in::<crate::appearance::ConfigState>(window, |_, window, cx| {
            let config = &cx.global::<crate::appearance::ConfigState>().config;
            window.set_background_appearance(crate::appearance::window_background(config));
        })
        .detach();
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                crate::appearance::reload(cx, false);
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = connecting.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.state = match result {
                    Ok((client, core, shell, home, path, clean_quit, api)) => {
                        // Agents are found where the login shell finds them.
                        if let Some(path) = path {
                            cx.set_global(AgentPath(path.into()));
                        }
                        cx.set_global(api.shell_env);
                        cx.set_global(api.tokens);
                        if let Some(server) = api.server {
                            cx.set_global(ApiServer(Arc::new(server)));
                        }
                        cx.set_global(ApiHandler(api.handler));
                        cx.set_global(api.forge_tokens);
                        let ui_path = crate::workspace::ui_path(&core.paths.root);
                        let mut workspace = Workspace::load(&ui_path);
                        if clean_quit {
                            workspace.forget_terminals();
                        }
                        let settings = WindowSettings {
                            shell,
                            home,
                            ui_path: Some(ui_path),
                            first_shell: true,
                            core: Some(core),
                        };
                        let requests = api.requests;
                        let server_error = api.server_error;
                        State::Ready(cx.new(|cx| {
                            let mut w =
                                WorkspaceWindow::new(client, workspace, settings, window, cx);
                            w.listen_api(requests, window, cx);
                            if let Some(error) = server_error {
                                w.show_banner(Banner::api_down(&error), cx);
                            }
                            w
                        }))
                    }
                    Err(error) => State::Failed(format!("{error:#}")),
                };
                cx.notify();
            });
        })
        .detach();
        Root {
            state: State::Connecting,
        }
    }
}

/// The local API, set up beside the core.
struct Api {
    shell_env: ShellEnv,
    tokens: ApiTokens,
    server: Option<ServerHandle>,
    /// Why the server could not start, for the window to say once.
    server_error: Option<String>,
    /// For the owner's own gestures.
    handler: AppHandler,
    /// The GitLab tokens, for the settings and the UI's offers.
    forge_tokens: ForgeTokens,
    /// What the server asks of the window.
    requests: smol::channel::Receiver<UiRequest>,
}

/// What the panes need to reach the API, in the run folder `run` (made private by the core's
/// start): the `sh1ft` link, the shells' variables, and the tokens kept by the last run, less
/// those of terminals not `alive`.
fn pane_api(
    run: &Path,
    path: Option<String>,
    alive: Option<&HashSet<String>>,
) -> (ShellEnv, ApiTokens) {
    let path = path.unwrap_or_else(|| FALLBACK_PATH.to_owned());
    let shell_env = ShellEnv::new(run, path);
    // A missing command only makes `sh1ft` unknown in the panes: never a reason not to start.
    let _ = link_cli(&shell_env.bin_dir);
    let mut tokens = Tokens::load(run.join(tokens::FILE));
    if let Some(alive) = alive {
        tokens.retain_terminals(|t| alive.contains(t));
    }
    (shell_env, ApiTokens::new(tokens))
}

/// The system's own folders, for a login environment without `PATH`.
const FALLBACK_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

impl Root {
    /// A root already holding its workspace (tests start their own core).
    pub fn ready(workspace: Entity<WorkspaceWindow>) -> Root {
        Root {
            state: State::Ready(workspace),
        }
    }

    /// The workspace, once the core is connected.
    pub fn workspace(&self) -> Option<Entity<WorkspaceWindow>> {
        match &self.state {
            State::Ready(workspace) => Some(workspace.clone()),
            State::Connecting | State::Failed(_) => None,
        }
    }
}

/// Makes [`quit`] the app's global `Quit` handler. GPUI runs a global action listener while it
/// holds the window out of the app, where the window cannot be read: the quit runs once that
/// update is over.
pub fn install_quit(cx: &mut App) {
    cx.on_action(|_: &crate::window::Quit, cx| cx.defer(quit));
}

/// `Quit` as the app's global handler: with nothing focused GPUI hands it to the app only. It
/// goes to the workspace (sh1ft has one window), which asks while agents work and stops the
/// terminals; without a workspace there is nothing to stop and the app quits at once.
pub fn quit(cx: &mut App) {
    match find_workspace(cx) {
        Some(workspace) => workspace.update(cx, |w, cx| w.request_quit(cx)),
        None => cx.quit(),
    }
}

/// The workspace of the first window holding one, under a `Root` or on its own (tests).
fn find_workspace(cx: &App) -> Option<Entity<WorkspaceWindow>> {
    cx.windows().into_iter().find_map(|window| {
        if let Some(root) = window.downcast::<Root>() {
            return root.read(cx).ok()?.workspace();
        }
        window.downcast::<WorkspaceWindow>()?.entity(cx).ok()
    })
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = crate::theme::current(cx);
        let message = |text: String| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_8()
                // No glass behind this screen: under Liquid Glass, `c.glass` is clear.
                .bg(if c.glass.a > 0. { c.glass } else { c.surface })
                .text_size(gpui::px(crate::theme::TEXT_BODY))
                .text_color(c.muted)
                .child(text)
        };
        match &self.state {
            State::Connecting => message("Starting the terminal core…".into()).into_any_element(),
            State::Failed(error) => {
                message(format!("The terminal core could not start: {error}")).into_any_element()
            }
            State::Ready(workspace) => workspace.clone().into_any_element(),
        }
    }
}
