//! The command palette: every action with its key, the open tabs, the config file and its
//! problems, filtered by a fuzzy query. In its `Add` mode, what `+ Add` puts in the task.

use std::io;
use std::path::{Path, PathBuf};

use gpui::{Context, Div, div, prelude::*, px};
use sh1ft_config::{BindAction, Problem, ThemeChoice};

use crate::appearance::AppearanceMode;
use crate::diff::diff_target;
use crate::fuzzy;
use crate::keymap::{Command, KeymapView, command};
use crate::panebar::bar_text;
use crate::sections::{agent_pane, task_row};
use crate::tab::Tab;
use crate::theme::{self, Chrome};
use crate::window::{RestorePane, WorkspaceWindow};
use crate::workspace::{Pane, Workspace, display_title, now_ms};

/// One line of the palette.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Action {
        name: &'static str,
        label: String,
        binding: Option<String>,
        run: Command,
    },
    Tab {
        id: u64,
        title: String,
        folder: Option<String>,
    },
    OpenConfig,
    /// The config's problems, when there are some.
    Problems(usize),
    /// Asks for a GitLab host and its token, kept in the Keychain.
    AddGitLabToken,
    /// Picks a side of the theme pair; `active` is the mode in force.
    Appearance {
        mode: AppearanceMode,
        active: bool,
    },
    /// `+ Add`: the diff of the task's agent (else its terminal), beside it.
    AddDiff {
        terminal: String,
    },
    /// `+ Add`: nvim in the focused pane's folder, right of it.
    AddNvim,
    /// `+ Add`: a shell right of the focused pane.
    AddShell,
    /// `+ Add`: another task's pane, moved into task `to`.
    MovePane {
        leaf: String,
        to: u64,
        /// The pane's bar title.
        title: String,
        /// Its task's title.
        task: String,
    },
}

impl Entry {
    /// What the query is matched against.
    pub fn text(&self) -> String {
        match self {
            Entry::Action { label, .. } => label.clone(),
            Entry::Tab { title, folder, .. } => match folder {
                Some(folder) => format!("{title} {folder}"),
                None => title.clone(),
            },
            Entry::OpenConfig => "Open Config File".into(),
            Entry::AddGitLabToken => "Add GitLab Token".into(),
            Entry::Appearance { mode, .. } => mode.label().into(),
            Entry::Problems(n) => format!("Show Config Problems ({n})"),
            Entry::AddDiff { .. } => "Diff".into(),
            Entry::AddNvim => "nvim".into(),
            Entry::AddShell => "Shell".into(),
            Entry::MovePane { title, task, .. } => format!("{title}  {task}"),
        }
    }
}

/// The actions the palette offers, by binding name, with their label.
pub(crate) const ACTIONS: [(&str, &str); 29] = [
    ("new_tab", "New Tab"),
    ("show_diff", "Show diff"),
    ("split_right", "Split Right"),
    ("split_down", "Split Down"),
    ("close_pane", "Close Pane"),
    ("close_tab", "Close Tab"),
    ("zoom", "Fill Pane"),
    ("add_pane", "Add Pane"),
    ("minimize_pane", "Minimize Pane"),
    ("focus_left", "Focus Pane Left"),
    ("focus_right", "Focus Pane Right"),
    ("focus_up", "Focus Pane Up"),
    ("focus_down", "Focus Pane Down"),
    ("resize_left", "Resize Pane Left"),
    ("resize_right", "Resize Pane Right"),
    ("resize_up", "Resize Pane Up"),
    ("resize_down", "Resize Pane Down"),
    ("next_tab", "Next Tab"),
    ("prev_tab", "Previous Tab"),
    ("search", "Find"),
    ("copy_mode", "Copy Mode"),
    ("copy", "Copy"),
    ("paste", "Paste"),
    ("reload_config", "Reload Config"),
    ("open_keymap", "Open Keymap File"),
    ("settings", "Settings"),
    ("quit", "Quit sh1ft"),
    ("next_waiting", "Go to Next Agent Waiting"),
    ("keep_awake", "Keep Awake: Cycle Mode"),
];

/// Everything the palette lists: actions, the appearance modes (only for a light/dark pair,
/// the only theme they pick a side of), the shelf's chips to restore, then tabs, then the
/// config.
pub fn entries(
    workspace: &Workspace,
    keymap: &KeymapView,
    problems: usize,
    theme: &ThemeChoice,
) -> Vec<Entry> {
    let actions = ACTIONS.iter().filter_map(|&(name, label)| {
        let run = command(&BindAction::Action(name.into(), None))?;
        Some(Entry::Action {
            name,
            label: label.into(),
            binding: keymap.binding(&run),
            run,
        })
    });
    let now = now_ms();
    let restores = workspace
        .shelf_chips()
        .into_iter()
        .enumerate()
        .map(|(i, leaf)| {
            let run = Command::Action(Box::new(RestorePane(i)));
            Entry::Action {
                name: "restore_pane",
                label: format!("Restore Pane: {}", bar_text(workspace, &leaf, now).title),
                binding: keymap.binding(&run),
                run,
            }
        })
        .collect::<Vec<_>>();
    let tabs = workspace.tabs.iter().filter_map(|tab| {
        let pane = workspace.tab_pane(tab)?;
        Some(Entry::Tab {
            id: tab.id,
            title: display_title(pane, None),
            folder: pane
                .cwd
                .as_ref()
                .and_then(|cwd| cwd.file_name())
                .map(|name| name.to_string_lossy().into_owned()),
        })
    });
    let appearance = match theme {
        ThemeChoice::LightDark { .. } => AppearanceMode::ALL
            .iter()
            .map(|&mode| Entry::Appearance {
                mode,
                active: mode == workspace.appearance,
            })
            .collect(),
        ThemeChoice::Single(_) => Vec::new(),
    };
    let problems = (problems > 0).then_some(Entry::Problems(problems));
    actions
        .chain(appearance)
        .chain(restores)
        .chain(tabs)
        .chain([Entry::OpenConfig, Entry::AddGitLabToken])
        .chain(problems)
        .collect()
}

/// What `+ Add` offers, in order: the diff of the selected task's agent (none without a
/// terminal), nvim, a shell, then each pane of every other task. Read from the workspace alone.
pub fn add_entries(ws: &Workspace, now_ms: u64) -> Vec<Entry> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let tab = ws.selected_tab();
    let diff = tab
        .and_then(|t| visible_terminal(ws, t))
        .map(|p| Entry::AddDiff {
            terminal: p.address.clone(),
        });
    let moves = tab.map_or_else(Vec::new, |here| {
        ws.tabs
            .iter()
            .filter(|other| other.id != here.id)
            .flat_map(|other| {
                let task = task_row(ws, other, now_ms, home.as_deref()).title;
                // A diff pane moves with its terminal, never alone.
                let terminals = other
                    .leaves()
                    .into_iter()
                    .filter(|l| diff_target(l).is_none());
                terminals.map(move |leaf| Entry::MovePane {
                    leaf: leaf.to_owned(),
                    to: here.id,
                    title: bar_text(ws, leaf, now_ms).title,
                    task: task.clone(),
                })
            })
            .collect()
    });
    diff.into_iter()
        .chain([Entry::AddNvim, Entry::AddShell])
        .chain(moves)
        .collect()
}

/// The terminal whose diff `+ Add` offers, among those in view with a folder (a diff needs
/// one): the task's agent, else the focused terminal ([`Workspace::tab_pane`]'s order), else the
/// first one in view.
fn visible_terminal<'a>(ws: &'a Workspace, tab: &Tab) -> Option<&'a Pane> {
    let visible = tab.visible();
    let usable = |p: &&Pane| visible.contains(&p.address.as_str()) && p.cwd.is_some();
    agent_pane(ws, tab)
        .filter(usable)
        .or_else(|| ws.tab_pane(tab).filter(usable))
        .or_else(|| {
            visible
                .iter()
                .filter_map(|leaf| ws.pane(leaf))
                .find(|p| p.cwd.is_some())
        })
}

/// What the command list is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every command, tab and config entry.
    Commands,
    /// `+ Add`: a pane to put in the selected task.
    Add,
}

pub struct Palette {
    pub query: String,
    pub selected: usize,
    pub entries: Vec<Entry>,
    pub mode: Mode,
}

impl Palette {
    pub fn new(entries: Vec<Entry>) -> Palette {
        Palette {
            query: String::new(),
            selected: 0,
            entries,
            mode: Mode::Commands,
        }
    }

    /// The palette in its `Add` mode, over [`add_entries`].
    pub fn add(entries: Vec<Entry>) -> Palette {
        Palette {
            mode: Mode::Add,
            ..Palette::new(entries)
        }
    }

    /// The entries the query matches, best first.
    pub fn shown(&self) -> Vec<&Entry> {
        let texts: Vec<(String, &Entry)> = self.entries.iter().map(|e| (e.text(), e)).collect();
        fuzzy::rank(&self.query, &texts, |(text, _)| text.as_str())
            .into_iter()
            .map(|(_, e)| *e)
            .collect()
    }

    pub fn chosen(&self) -> Option<&Entry> {
        self.shown().get(self.selected).copied()
    }

    pub fn type_text(&mut self, text: &str) {
        self.query.push_str(text);
        self.selected = 0;
    }

    pub fn backspace(&mut self) {
        self.query.pop();
        self.selected = 0;
    }

    /// Moves the selection, wrapping at both ends.
    pub fn move_by(&mut self, delta: isize) {
        let n = self.shown().len();
        if n == 0 {
            return;
        }
        let n = n as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
    }
}

/// What the palette overlay shows.
pub enum Shown {
    Commands(Palette),
    Problems(Vec<Problem>),
    /// A comment typed for a diff pane's line.
    Comment(CommentInput),
    /// A GitLab host, then its token.
    Token(TokenInput),
}

/// A GitLab token being added: the host first, then the token, never shown.
#[derive(Default)]
pub struct TokenInput {
    /// Once given, the token is asked for.
    pub host: Option<String>,
    pub text: String,
    /// Why the last host was not taken.
    pub problem: Option<String>,
}

/// The token is never shown, in no form a log or a screenshot could keep.
impl std::fmt::Debug for TokenInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenInput")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// What the token input says above its text: the step, and that the token needs scope `api`.
pub fn token_prompt(input: &TokenInput) -> String {
    match &input.host {
        None => "GitLab host, as in its URL (gitlab.com)  ·  ⏎ next  ·  ⎋ cancel".to_owned(),
        Some(host) => format!(
            "Personal access token for {}, with the api scope  ·  ⌘V paste  ·  ⏎ save  ·  ⎋ cancel",
            crate::diff::review::sanitize(host)
        ),
    }
}

/// What the input shows of its text: the host as typed, the token as dots.
pub fn token_shown(input: &TokenInput) -> String {
    match input.host {
        None => crate::diff::review::sanitize(&input.text),
        Some(_) => "•".repeat(input.text.chars().count().min(64)),
    }
}

/// The host typed, as `origin` URLs name it (a port allowed): no scheme, path, user or space.
pub fn host_of(text: &str) -> Option<String> {
    let host = text.trim().to_owned();
    let remote = sh1ft_forge::parse_remote(&format!("https://{host}/group/project"))?;
    (remote.host == host).then_some(host)
}

/// The comment being typed for the line under a diff pane's cursor.
pub struct CommentInput {
    /// The terminal whose diff pane gets the comment.
    pub terminal: String,
    /// Where it goes: `path:line`.
    pub target: String,
    pub text: String,
}

/// The text a key types into the palette's input, without control characters; none with
/// control or command held.
pub(crate) fn typed(key: &gpui::Keystroke) -> Option<String> {
    let m = key.modifiers;
    if m.control || m.platform {
        return None;
    }
    key.key_char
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
        })
}

/// Creates a config file with `starter` in it when it does not exist; leaves one that does.
pub fn ensure_config_file(path: &Path, starter: &str) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| io::Write::write_all(&mut f, starter.as_bytes()))
}

/// A `file://` URL for a path, every byte but the unreserved ones and `/` escaped.
pub fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// Rows shown at once; the list scrolls with the selection.
const ROWS: usize = 10;

fn row(c: &Chrome, selected: bool) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(theme::CHIP_RADIUS))
        .text_size(px(theme::TEXT_BODY))
        .when(selected, |d| d.bg(c.hover))
}

fn entry_row(entry: &Entry, selected: bool, c: &Chrome) -> Div {
    let (label, detail) = match entry {
        Entry::Action { label, binding, .. } => (label.clone(), binding.clone()),
        Entry::Tab { title, folder, .. } => (title.clone(), folder.clone()),
        Entry::MovePane { title, task, .. } => (title.clone(), Some(task.clone())),
        other => (other.text(), None),
    };
    // The mode in force in the accent, as the sidebar's cup is when Keep Awake is on.
    let active = matches!(entry, Entry::Appearance { active: true, .. });
    row(c, selected)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(if active { c.accent } else { c.text })
                .child(label),
        )
        .children(detail.map(|d| {
            div()
                .flex_none()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(d)
        }))
}

fn commands(p: &Palette, c: &Chrome) -> Div {
    let shown = p.shown();
    let start = p.selected.saturating_sub(ROWS - 1);
    let input = if p.query.is_empty() {
        div().text_color(c.muted).child(match p.mode {
            Mode::Commands => "Run a command or go to a tab…",
            Mode::Add => "Add a pane to this task…",
        })
    } else {
        div().text_color(c.text).child(format!("{}▏", p.query))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .border_b_1()
                .border_color(c.hairline)
                .text_size(px(theme::TEXT_BODY))
                .child(input),
        )
        .child(
            div()
                .p(px(6.))
                .flex()
                .flex_col()
                .when(shown.is_empty(), |d| {
                    d.child(row(c, false).text_color(c.muted).child("No match"))
                })
                .children(
                    shown
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(ROWS)
                        .map(|(i, e)| entry_row(e, i == p.selected, c)),
                ),
        )
}

fn comment(input: &CommentInput, c: &Chrome) -> Div {
    let text = if input.text.is_empty() {
        div().text_color(c.muted).child("Comment for the agent…")
    } else {
        div()
            .text_color(c.text)
            .child(format!("{}▏", crate::diff::review::sanitize(&input.text)))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .pt(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(format!(
                    "Comment on {}  ·  ⏎ add  ·  ⎋ cancel",
                    input.target
                )),
        )
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .text_size(px(theme::TEXT_BODY))
                .child(text),
        )
}

fn token(input: &TokenInput, c: &Chrome) -> Div {
    let shown = token_shown(input);
    let text = if shown.is_empty() {
        div().text_color(c.muted).child(match input.host {
            None => "gitlab.example.com",
            Some(_) => "glpat-…",
        })
    } else {
        div().text_color(c.text).child(format!("{shown}▏"))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .pt(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(token_prompt(input)),
        )
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .text_size(px(theme::TEXT_BODY))
                .child(text),
        )
        .children(input.problem.clone().map(|problem| {
            div()
                .px(px(14.))
                .pb(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(problem)
        }))
}

fn problems(list: &[Problem], c: &Chrome) -> Div {
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child("Config problems"),
        )
        .children(list.iter().map(|p| {
            let place = p
                .file
                .as_ref()
                .map_or_else(String::new, |file| file.display().to_string());
            div()
                .flex()
                .flex_col()
                .text_size(px(theme::TEXT_XS))
                .when(!place.is_empty(), |d| {
                    d.child(div().text_color(c.muted).child(place))
                })
                .child(div().text_color(c.text).child(p.message.clone()))
        }))
}

/// The palette over the window: a click outside closes it.
pub(crate) fn overlay(shown: &Shown, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let body = match shown {
        Shown::Commands(p) => commands(p, c),
        Shown::Problems(list) => problems(list, c),
        Shown::Comment(input) => comment(input, c),
        Shown::Token(input) => token(input, c),
    };
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(72.))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|w, _, window, cx| w.close_palette(window, cx)),
        )
        .child(
            theme::overlay(c)
                .id("palette")
                .w(px(560.))
                .max_h(px(420.))
                .overflow_y_scroll()
                // A click inside stays inside.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body),
        )
}

#[cfg(test)]
mod tests {
    use sh1ft_config::{Config, KeymapMode};

    use super::*;

    fn binding_of(entries: &[Entry], wanted: &str) -> Option<String> {
        entries.iter().find_map(|e| match e {
            Entry::Action { name, binding, .. } if *name == wanted => binding.clone(),
            _ => None,
        })
    }

    #[test]
    fn entries_show_the_active_mode_binding() {
        let mut config = Config {
            keymap: KeymapMode::Prefix,
            ..Config::default()
        };
        let list = entries(
            &Workspace::default(),
            &KeymapView::from_config(&config),
            0,
            &Config::default().theme,
        );
        let split = binding_of(&list, "split_right").unwrap();
        assert!(split.contains("^A -"), "{split}");
        assert!(split.contains("⌘D"), "{split}");
        config.keymap = KeymapMode::Default;
        let list = entries(
            &Workspace::default(),
            &KeymapView::from_config(&config),
            0,
            &Config::default().theme,
        );
        assert_eq!(binding_of(&list, "split_right").as_deref(), Some("⌘D"));
        assert_eq!(binding_of(&list, "split_down").as_deref(), Some("⇧⌘D"));
    }

    #[test]
    fn config_entries_and_problems_only_when_there_are_some() {
        let keymap = KeymapView::from_config(&Config::default());
        let list = entries(&Workspace::default(), &keymap, 0, &Config::default().theme);
        assert!(list.contains(&Entry::OpenConfig));
        assert!(!list.iter().any(|e| matches!(e, Entry::Problems(_))));
        let list = entries(&Workspace::default(), &keymap, 2, &Config::default().theme);
        assert!(list.contains(&Entry::Problems(2)));
    }

    #[test]
    fn appearance_commands_need_a_pair() {
        let keymap = KeymapView::from_config(&Config::default());
        let mut ws = Workspace::default();
        ws.appearance = AppearanceMode::Dark;
        let pair = ThemeChoice::LightDark {
            light: "sh1ft-light".into(),
            dark: "sh1ft-dark".into(),
        };
        let shown: Vec<(String, bool)> = entries(&ws, &keymap, 0, &pair)
            .into_iter()
            .filter_map(|e| match e {
                Entry::Appearance { mode, active } => Some((appearance_label(mode), active)),
                _ => None,
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Appearance: System".to_owned(), false),
                ("Appearance: Light".to_owned(), false),
                ("Appearance: Dark".to_owned(), true),
            ]
        );
        let single = ThemeChoice::Single("catppuccin-mocha".into());
        assert!(
            !entries(&ws, &keymap, 0, &single)
                .iter()
                .any(|e| matches!(e, Entry::Appearance { .. }))
        );
    }

    fn appearance_label(mode: AppearanceMode) -> String {
        Entry::Appearance {
            mode,
            active: false,
        }
        .text()
    }

    #[test]
    fn the_config_file_is_created_once_with_its_starter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sh1ft/settings.json");
        ensure_config_file(&path, "{}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}\n");
        std::fs::write(&path, "{ \"font\": {} }\n").unwrap();
        ensure_config_file(&path, "{}\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ \"font\": {} }\n"
        );
    }

    #[test]
    fn file_urls_escape_spaces() {
        assert_eq!(
            file_url(Path::new("/Users/a b/.config/sh1ft/config")),
            "file:///Users/a%20b/.config/sh1ft/config"
        );
    }

    #[test]
    fn hosts_are_bare_names() {
        assert_eq!(
            host_of(" gitlab.example.invalid:8443 ").as_deref(),
            Some("gitlab.example.invalid:8443")
        );
        for bad in [
            "",
            "https://gitlab.example.invalid",
            "gitlab.example.invalid/x",
            "user@gitlab.example.invalid",
            "a b",
        ] {
            assert_eq!(host_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_token_is_never_shown() {
        let input = TokenInput {
            host: Some("gitlab.example.invalid".into()),
            text: "glpat-SECRET".into(),
            problem: None,
        };
        assert_eq!(token_shown(&input), "••••••••••••");
        assert!(!format!("{input:?}").contains("SECRET"));
        assert!(token_prompt(&input).contains("api scope"));
    }

    fn three_tasks() -> Workspace {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let terminal = |address: &str| TerminalInfo {
            address: address.into(),
            state: "live".into(),
            cwd: Some("/tmp".into()),
            ..TerminalInfo::default()
        };
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a"),
            terminal("b"),
            terminal("c"),
        ]));
        ws
    }

    #[test]
    fn add_lists_diff_nvim_shell_then_other_panes() {
        let mut ws = three_tasks();
        let here = ws.tabs[1].id;
        ws.select(here);
        let list = add_entries(&ws, 0);
        assert_eq!(
            list[..3],
            [
                Entry::AddDiff {
                    terminal: "b".into()
                },
                Entry::AddNvim,
                Entry::AddShell,
            ]
        );
        let moves: Vec<(&str, u64)> = list[3..]
            .iter()
            .map(|e| match e {
                Entry::MovePane { leaf, to, .. } => (leaf.as_str(), *to),
                other => panic!("not a move: {other:?}"),
            })
            .collect();
        assert_eq!(moves, [("a", here), ("c", here)]);
        assert_eq!(
            list.iter().map(Entry::text).take(3).collect::<Vec<_>>(),
            ["Diff", "nvim", "Shell"]
        );
        let p = Palette::add(list);
        assert_eq!(p.mode, Mode::Add);
        assert!(matches!(p.chosen(), Some(Entry::AddDiff { .. })));
    }

    #[test]
    fn add_moves_terminals_never_diff_panes() {
        let mut ws = three_tasks();
        ws.open_diff("a").unwrap();
        let here = ws.tabs[1].id;
        ws.select(here);
        let moved: Vec<String> = add_entries(&ws, 0)
            .into_iter()
            .filter_map(|e| match e {
                Entry::MovePane { leaf, .. } => Some(leaf),
                _ => None,
            })
            .collect();
        assert_eq!(moved, ["a", "c"]);
    }

    #[test]
    fn the_diff_entry_follows_a_visible_terminal() {
        use sh1ft_hc::{CoreEvent, Status, TerminalInfo};
        let mut ws = three_tasks();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "b".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                status: Some(Status {
                    state: "working".into(),
                    app: "claude-code".into(),
                    ..Status::default()
                }),
                ..TerminalInfo::default()
            },
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "b".into()
            },
            "the agent first"
        );
        ws.minimize_focused();
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "a".into()
            },
            "a shelved agent gives way to a terminal in view"
        );
    }

    #[test]
    fn the_diff_entry_skips_a_terminal_without_a_folder() {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "b".into(),
                state: "live".into(),
                cwd: Some("/tmp".into()),
                ..TerminalInfo::default()
            },
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.focus("a");
        assert_eq!(
            add_entries(&ws, 0)[0],
            Entry::AddDiff {
                terminal: "b".into()
            },
            "the focused terminal has no folder: another one in view opens the diff"
        );
    }

    #[test]
    fn add_offers_no_diff_without_a_terminal() {
        let list = add_entries(&Workspace::default(), 0);
        assert_eq!(list, [Entry::AddNvim, Entry::AddShell]);
    }

    #[test]
    fn the_palette_restores_each_shelved_pane_and_says_fill() {
        let mut ws = three_tasks();
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.minimize_focused();
        let keymap = KeymapView::from_config(&Config::default());
        let list = entries(&ws, &keymap, 0, &Config::default().theme);
        let restore = list.iter().find_map(|e| match e {
            Entry::Action {
                name: "restore_pane",
                label,
                binding,
                run,
            } => Some((label.clone(), binding.clone(), run.clone())),
            _ => None,
        });
        let (label, binding, run) = restore.expect("a restore entry");
        assert!(label.starts_with("Restore Pane: "), "{label}");
        assert_eq!(binding.as_deref(), Some("⌥⌘1"));
        assert!(matches!(run, Command::Action(a) if a.partial_eq(&crate::window::RestorePane(0))));
        let labels: Vec<String> = list.iter().map(Entry::text).collect();
        for wanted in ["Fill Pane", "Add Pane", "Minimize Pane"] {
            assert!(labels.iter().any(|l| l == wanted), "{wanted}");
        }
    }

    #[test]
    fn typing_filters_and_moving_wraps() {
        let keymap = KeymapView::from_config(&Config::default());
        let mut p = Palette::new(entries(
            &Workspace::default(),
            &keymap,
            0,
            &Config::default().theme,
        ));
        p.type_text("split r");
        assert!(matches!(
            p.chosen(),
            Some(Entry::Action {
                name: "split_right",
                ..
            })
        ));
        p.move_by(-1);
        assert_eq!(
            p.selected,
            p.shown().len() - 1,
            "up from the first wraps to the last"
        );
        p.backspace();
        assert_eq!(p.query, "split ");
        assert_eq!(p.selected, 0, "a new query starts at the top");
    }
}
