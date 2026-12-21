//! What a pane's bar says: a title and a muted line, read from the workspace alone. The bar is
//! drawn every frame: no disk, no git.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::browser::browser_target;
use crate::diff::diff_target;
use crate::diff::review::sanitize;
use crate::sections::{age, agent_name, folder_label, short_label, state_label};
use crate::workspace::{Pane, Workspace, display_title};

/// A pane bar's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BarText {
    pub title: String,
    pub sub: String,
}

/// What the bar of `leaf` says. A diff leaf's muted line is its view's to tell
/// ([`crate::diff::view::DiffView::bar_sub`]): it comes back empty here.
pub(crate) fn bar_text(ws: &Workspace, leaf: &str, now_ms: u64) -> BarText {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    bar_text_in(ws, leaf, now_ms, home.as_deref())
}

fn bar_text_in(ws: &Workspace, leaf: &str, now_ms: u64, home: Option<&Path>) -> BarText {
    if diff_target(leaf).is_some() {
        return BarText {
            title: "Diff".into(),
            sub: String::new(),
        };
    }
    if browser_target(leaf).is_some() {
        return BarText {
            title: "Browser".into(),
            sub: String::new(),
        };
    }
    let Some(pane) = ws.pane(leaf) else {
        return BarText {
            title: sanitize(leaf),
            sub: String::new(),
        };
    };
    let program = pane.program.as_deref().filter(|p| !p.is_empty());
    // The name it was started with (`sh1ft run --name web`) before its program (`node`).
    let name = || {
        named(pane)
            .or_else(|| program.map(str::to_owned))
            .unwrap_or_else(|| display_title(pane, None))
    };
    if let Some(status) = pane.status.as_ref() {
        let agent = agent_name(&status.app);
        let mut sub = state_label(status);
        if let Some(since) = pane.since {
            sub.push(' ');
            sub.push_str(&age(Duration::from_millis(now_ms.saturating_sub(since))));
        }
        let title = match (named(pane), agent.is_empty()) {
            (Some(own), false) => format!("{own} · {}", sanitize(&agent)),
            (_, false) => sanitize(&agent),
            (_, true) => sanitize(&name()),
        };
        return BarText {
            title,
            sub: sanitize(&sub),
        };
    }
    if program == Some("nvim") {
        return BarText {
            title: "nvim".into(),
            sub: pane
                .command
                .as_deref()
                .and_then(file_argument)
                .map(sanitize)
                .unwrap_or_default(),
        };
    }
    BarText {
        title: sanitize(&name()),
        sub: sanitize(&folder_label(pane.cwd.as_deref(), home)),
    }
}

/// The name a terminal was started with (`sh1ft run --name`), cleaned and cut short as the
/// sidebar shows it.
fn named(pane: &Pane) -> Option<String> {
    pane.name
        .as_deref()
        .filter(|n| !n.is_empty())
        .map(short_label)
}

/// The first argument of `argv` that is not an option: the file an editor opened.
fn file_argument(argv: &[String]) -> Option<&str> {
    argv.iter()
        .skip(1)
        .map(String::as_str)
        .find(|arg| !arg.starts_with('-') && !arg.starts_with('+'))
}

#[cfg(test)]
mod tests {
    use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

    use super::*;

    fn terminal(address: &str, cwd: Option<&Path>) -> TerminalInfo {
        TerminalInfo {
            address: address.into(),
            state: "live".into(),
            cwd: cwd.map(Path::to_path_buf),
            ..TerminalInfo::default()
        }
    }

    #[test]
    fn an_agent_bar_says_what_it_does() {
        let now = 10_000_000;
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            status_ms: Some(now - 4 * 60_000),
            status: Some(Status {
                state: "blocked".into(),
                kind: Some("permission".into()),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..terminal("a", None)
        }]));
        assert_eq!(
            bar_text_in(&ws, "a", now, None),
            BarText {
                title: "Claude Code".into(),
                sub: "Needs permission 4m".into(),
            }
        );
    }

    #[test]
    fn a_named_agent_bar_says_its_name_and_provider() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            name: Some("reviewer\u{1b}[2J of the whole lot".into()),
            status: Some(Status {
                state: "working".into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..terminal("a", None)
        }]));
        assert_eq!(
            bar_text_in(&ws, "a", 0, None).title,
            "reviewer[2J of t… · Claude Code"
        );
    }

    #[test]
    fn a_named_command_bar_says_its_name_not_its_program() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                name: Some("web".into()),
                ..terminal("a", Some(Path::new("/Users/me/code/sh1ft")))
            },
            TerminalInfo {
                name: Some("helper".into()),
                status: Some(Status {
                    state: "working".into(),
                    ..Status::default()
                }),
                ..terminal("b", None)
            },
        ]));
        ws.panes[0].program = Some("node".into());
        ws.panes[1].program = Some("bash".into());
        let home = Some(Path::new("/Users/me"));
        assert_eq!(
            bar_text_in(&ws, "a", 0, home),
            BarText {
                title: "web".into(),
                sub: "sh1ft".into(),
            }
        );
        assert_eq!(
            bar_text_in(&ws, "b", 0, home).title,
            "helper",
            "a status without a known agent"
        );
    }

    #[test]
    fn a_shell_bar_names_its_folder() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", Some(Path::new("/Users/me/code/sh1ft"))),
            terminal("b", Some(Path::new("/Users/me"))),
        ]));
        ws.panes[0].program = Some("zsh".into());
        let home = Some(Path::new("/Users/me"));
        assert_eq!(
            bar_text_in(&ws, "a", 0, home),
            BarText {
                title: "zsh".into(),
                sub: "sh1ft".into(),
            }
        );
        assert_eq!(bar_text_in(&ws, "b", 0, home).sub, "~");
    }

    #[test]
    fn an_editor_bar_names_its_file() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None),
            terminal("b", None),
        ]));
        ws.panes[0].program = Some("nvim".into());
        ws.panes[0].command = Some(vec![
            "nvim".into(),
            "-O".into(),
            "+12".into(),
            "src/main.rs".into(),
        ]);
        ws.panes[1].program = Some("nvim".into());
        assert_eq!(
            bar_text_in(&ws, "a", 0, None),
            BarText {
                title: "nvim".into(),
                sub: "src/main.rs".into(),
            }
        );
        assert_eq!(
            bar_text_in(&ws, "b", 0, None),
            BarText {
                title: "nvim".into(),
                sub: String::new(),
            }
        );
    }

    #[test]
    fn a_diff_bar_is_titled_diff() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None)]));
        ws.open_diff("a").unwrap();
        let leaf = crate::diff::diff_leaf("a");
        assert_eq!(bar_text_in(&ws, &leaf, 0, None).title, "Diff");
    }

    #[test]
    fn a_browser_bar_is_titled_browser() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None)]));
        let task = ws.tabs[0].key.clone();
        ws.open_browser(&task, "a", false).unwrap();
        let leaf = crate::browser::browser_leaf(&task);
        assert_eq!(bar_text_in(&ws, &leaf, 0, None).title, "Browser");
    }
}
