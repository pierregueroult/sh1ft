//! The command palette: every action with its key, the open tabs, the config file and its
//! problems, filtered by a fuzzy query.

use std::io;
use std::path::Path;

use gpui::{Context, Div, div, prelude::*, px};
use sh1ft_config::{BindAction, Problem};

use crate::fuzzy;
use crate::keymap::{Command, KeymapView, command};
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::{Workspace, display_title};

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
            Entry::Problems(n) => format!("Show Config Problems ({n})"),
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
    ("zoom", "Zoom Pane"),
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
    ("toggle_sidebar_view", "Switch Sidebar View"),
    ("toggle_pin", "Pin or Unpin Terminal"),
    ("keep_awake", "Keep Awake: Cycle Mode"),
];

/// Everything the palette lists: actions, then tabs, then the config.
pub fn entries(workspace: &Workspace, keymap: &KeymapView, problems: usize) -> Vec<Entry> {
    let actions = ACTIONS.iter().filter_map(|&(name, label)| {
        let run = command(&BindAction::Action(name.into(), None))?;
        Some(Entry::Action {
            name,
            label: label.into(),
            binding: keymap.binding(&run),
            run,
        })
    });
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
    let problems = (problems > 0).then_some(Entry::Problems(problems));
    actions
        .chain(tabs)
        .chain([Entry::OpenConfig, Entry::AddGitLabToken])
        .chain(problems)
        .collect()
}

pub struct Palette {
    pub query: String,
    pub selected: usize,
    pub entries: Vec<Entry>,
}

impl Palette {
    pub fn new(entries: Vec<Entry>) -> Palette {
        Palette {
            query: String::new(),
            selected: 0,
            entries,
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
        other => (other.text(), None),
    };
    row(c, selected)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.text)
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
        div()
            .text_color(c.muted)
            .child("Run a command or go to a tab…")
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
        let list = entries(&Workspace::default(), &KeymapView::from_config(&config), 0);
        let split = binding_of(&list, "split_right").unwrap();
        assert!(split.contains("^A -"), "{split}");
        assert!(split.contains("⌘D"), "{split}");
        config.keymap = KeymapMode::Default;
        let list = entries(&Workspace::default(), &KeymapView::from_config(&config), 0);
        assert_eq!(binding_of(&list, "split_right").as_deref(), Some("⌘D"));
        assert_eq!(binding_of(&list, "split_down").as_deref(), Some("⇧⌘D"));
    }

    #[test]
    fn config_entries_and_problems_only_when_there_are_some() {
        let keymap = KeymapView::from_config(&Config::default());
        let list = entries(&Workspace::default(), &keymap, 0);
        assert!(list.contains(&Entry::OpenConfig));
        assert!(!list.iter().any(|e| matches!(e, Entry::Problems(_))));
        let list = entries(&Workspace::default(), &keymap, 2);
        assert!(list.contains(&Entry::Problems(2)));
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

    #[test]
    fn typing_filters_and_moving_wraps() {
        let keymap = KeymapView::from_config(&Config::default());
        let mut p = Palette::new(entries(&Workspace::default(), &keymap, 0));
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
