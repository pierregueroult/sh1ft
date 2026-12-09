//! The window's root: shown at once, it connects to the core in the background, then holds the
//! workspace (or says why it could not).

use std::path::PathBuf;

use gpui::{Context, Entity, Window, div, prelude::*};

use crate::core::{CorePaths, ensure_core, hc_binary, login_env};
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
            let bin = hc_binary()?;
            let client = ensure_core(&bin, &paths, &env).await?;
            let shell = env.get("SHELL").cloned().unwrap_or(shell);
            let home = env
                .get("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| paths.root.clone());
            let path = env.get("PATH").cloned();
            let core = CoreLaunch { bin, paths, env };
            anyhow::Ok((client, core, shell, home, path))
        });
        // Light and dark follow the system; a config edited elsewhere applies when the window
        // comes back to the front.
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
                    Ok((client, core, shell, home, path)) => {
                        // Agents are found where the login shell finds them.
                        if let Some(path) = path {
                            cx.set_global(AgentPath(path.into()));
                        }
                        let ui_path = core.paths.root.join("ui.json");
                        let workspace = Workspace::load(&ui_path);
                        let settings = WindowSettings {
                            shell,
                            home,
                            ui_path: Some(ui_path),
                            first_shell: true,
                            core: Some(core),
                        };
                        State::Ready(cx.new(|cx| {
                            WorkspaceWindow::new(client, workspace, settings, window, cx)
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
