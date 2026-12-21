//! The two keyboard modes: the default one, cmd bindings through GPUI's keymap, and the prefix
//! one (tmux-style), a small state machine on top of it run by the window.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Action, App, DummyKeyboardMapper, KeyBinding, Keystroke};
use sh1ft_config::{BindAction, Config, KeymapMode, Trigger};
use sh1ft_term::{Copy, Paste};

use crate::diff;
use crate::window::{
    AddPane, ClosePane, CloseTab, CopyMode, FocusDown, FocusLeft, FocusRight, FocusUp, GotoTab,
    KeepAwake, MinimizePane, MovePaneDown, MovePaneLeft, MovePaneRight, MovePaneUp, NewTab,
    NextTab, NextWaiting, OpenConfig, OpenKeymap, OpenSettings, Palette, PrevTab, Quit,
    ReloadConfig, ResizeDown, ResizeLeft, ResizeRight, ResizeUp, RestorePane, Search, SendText,
    ShowDiff, SplitDown, SplitRight, ToggleControl, ToggleSidebar, Zoom,
};

/// What a key does.
pub enum Command {
    Action(Box<dyn Action>),
    /// Bytes for the focused pane's program.
    Text(String),
}

impl Clone for Command {
    fn clone(&self) -> Command {
        match self {
            Command::Action(action) => Command::Action(action.boxed_clone()),
            Command::Text(text) => Command::Text(text.clone()),
        }
    }
}

impl PartialEq for Command {
    fn eq(&self, other: &Command) -> bool {
        match (self, other) {
            (Command::Action(a), Command::Action(b)) => a.partial_eq(&**b),
            (Command::Text(a), Command::Text(b)) => a == b,
            _ => false,
        }
    }
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Command::Action(action) => write!(f, "Action({})", action.name()),
            Command::Text(text) => write!(f, "Text({text:?})"),
        }
    }
}

impl Command {
    /// As a GPUI action: text goes through `SendText`.
    fn into_action(self) -> Box<dyn Action> {
        match self {
            Command::Action(action) => action,
            Command::Text(text) => Box::new(SendText(text)),
        }
    }
}

fn action(name: &str, arg: Option<u32>) -> Option<Box<dyn Action>> {
    Some(match name {
        "new_tab" => Box::new(NewTab),
        "close_pane" => Box::new(ClosePane),
        "close_tab" => Box::new(CloseTab),
        "split_right" => Box::new(SplitRight),
        "split_down" => Box::new(SplitDown),
        "focus_left" => Box::new(FocusLeft),
        "focus_down" => Box::new(FocusDown),
        "focus_up" => Box::new(FocusUp),
        "focus_right" => Box::new(FocusRight),
        "resize_left" => Box::new(ResizeLeft),
        "resize_down" => Box::new(ResizeDown),
        "resize_up" => Box::new(ResizeUp),
        "resize_right" => Box::new(ResizeRight),
        "move_pane_left" => Box::new(MovePaneLeft),
        "move_pane_down" => Box::new(MovePaneDown),
        "move_pane_up" => Box::new(MovePaneUp),
        "move_pane_right" => Box::new(MovePaneRight),
        "zoom" => Box::new(Zoom),
        "next_tab" => Box::new(NextTab),
        "prev_tab" => Box::new(PrevTab),
        "goto_tab" => Box::new(GotoTab(nth(arg?)?)),
        "copy_mode" => Box::new(CopyMode),
        "search" => Box::new(Search),
        "palette" => Box::new(Palette),
        "copy" => Box::new(Copy),
        "paste" => Box::new(Paste),
        "reload_config" => Box::new(ReloadConfig),
        "open_config" => Box::new(OpenConfig),
        "open_keymap" => Box::new(OpenKeymap),
        "settings" => Box::new(OpenSettings),
        "quit" => Box::new(Quit),
        "next_waiting" => Box::new(NextWaiting),
        "keep_awake" => Box::new(KeepAwake),
        "show_diff" => Box::new(ShowDiff),
        "add_pane" => Box::new(AddPane),
        "minimize_pane" => Box::new(MinimizePane),
        "restore_pane" => Box::new(RestorePane(nth(arg?)?)),
        "toggle_sidebar" => Box::new(ToggleSidebar),
        "toggle_control" => Box::new(ToggleControl),
        _ => return None,
    })
}

/// A numbered action's argument, 1 to 9, from 0.
fn nth(arg: u32) -> Option<usize> {
    (1..=9).contains(&arg).then(|| arg as usize - 1)
}

/// The command a binding runs; None for `null`, which only removes a default.
pub fn command(bind: &BindAction) -> Option<Command> {
    match bind {
        BindAction::Action(name, arg) => action(name, *arg).map(Command::Action),
        BindAction::Text(text) => Some(Command::Text(text.clone())),
        BindAction::Unbind => None,
    }
}

fn named(name: &str) -> Command {
    command(&BindAction::Action(name.into(), None)).expect("a known action")
}

fn numbered(name: &str, n: u32) -> Command {
    command(&BindAction::Action(name.into(), Some(n))).expect("a number from 1 to 9")
}

/// The default mode's bindings, as GPUI keystrokes (Ghostty's macOS defaults).
pub fn default_bindings() -> Vec<(&'static str, Command)> {
    const NAMED: [(&str, &str); 35] = [
        ("cmd-t", "new_tab"),
        ("cmd-w", "close_pane"),
        ("cmd-shift-w", "close_tab"),
        ("cmd-d", "split_right"),
        ("cmd-shift-d", "split_down"),
        ("cmd-alt-left", "focus_left"),
        ("cmd-alt-down", "focus_down"),
        ("cmd-alt-up", "focus_up"),
        ("cmd-alt-right", "focus_right"),
        ("cmd-ctrl-left", "resize_left"),
        ("cmd-ctrl-down", "resize_down"),
        ("cmd-ctrl-up", "resize_up"),
        ("cmd-ctrl-right", "resize_right"),
        ("cmd-alt-shift-left", "move_pane_left"),
        ("cmd-alt-shift-down", "move_pane_down"),
        ("cmd-alt-shift-up", "move_pane_up"),
        ("cmd-alt-shift-right", "move_pane_right"),
        ("cmd-shift-enter", "zoom"),
        // GPUI names a shifted symbol by the character it types: cmd-shift-] is cmd-}.
        ("cmd-}", "next_tab"),
        ("cmd-{", "prev_tab"),
        ("ctrl-tab", "next_tab"),
        ("ctrl-shift-tab", "prev_tab"),
        ("cmd-f", "search"),
        ("cmd-shift-c", "copy_mode"),
        ("cmd-shift-p", "palette"),
        ("cmd-c", "copy"),
        ("cmd-v", "paste"),
        ("cmd-,", "settings"),
        ("cmd-<", "reload_config"),
        ("cmd-q", "quit"),
        ("cmd-shift-a", "next_waiting"),
        ("cmd-alt-s", "add_pane"),
        ("cmd-shift-m", "minimize_pane"),
        ("cmd-b", "toggle_sidebar"),
        // The spec's `cmd-shift-return` is `zoom` already; never a bare Escape, which pages use.
        ("cmd-alt-enter", "toggle_control"),
    ];
    const TABS: [&str; 9] = [
        "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
    ];
    // The shelf's chips, by the same digit keys: they move with the layout as `cmd-1` does.
    const SHELF: [&str; 9] = [
        "cmd-alt-1",
        "cmd-alt-2",
        "cmd-alt-3",
        "cmd-alt-4",
        "cmd-alt-5",
        "cmd-alt-6",
        "cmd-alt-7",
        "cmd-alt-8",
        "cmd-alt-9",
    ];
    NAMED
        .iter()
        .map(|(key, name)| (*key, named(name)))
        .chain(
            TABS.iter()
                .zip(1..)
                .map(|(key, n)| (*key, numbered("goto_tab", n))),
        )
        .chain(
            SHELF
                .iter()
                .zip(1..)
                .map(|(key, n)| (*key, numbered("restore_pane", n))),
        )
        .collect()
}

/// The prefix mode's keys after the prefix: (key, command, repeatable).
pub fn prefix_defaults() -> Vec<(&'static str, Command, bool)> {
    const NAMED: [(&str, &str); 25] = [
        ("c", "new_tab"),
        ("x", "close_pane"),
        ("-", "split_right"),
        ("_", "split_down"),
        ("h", "focus_left"),
        ("j", "focus_down"),
        ("k", "focus_up"),
        ("l", "focus_right"),
        ("H", "resize_left"),
        ("J", "resize_down"),
        ("K", "resize_up"),
        ("L", "resize_right"),
        ("ctrl-h", "move_pane_left"),
        ("ctrl-j", "move_pane_down"),
        ("ctrl-k", "move_pane_up"),
        ("ctrl-l", "move_pane_right"),
        ("z", "zoom"),
        ("n", "next_tab"),
        ("p", "prev_tab"),
        ("[", "copy_mode"),
        ("/", "search"),
        (":", "palette"),
        ("a", "next_waiting"),
        ("+", "add_pane"),
        ("m", "minimize_pane"),
    ];
    // Tasks are numbered 1 to 9: no `0`. The shelf's chips have no key here: click them, or
    // pick them in the palette.
    const DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    // The same row on a French AZERTY keyboard, unshifted.
    const AZERTY: [&str; 9] = ["&", "é", "\"", "'", "(", "§", "è", "!", "ç"];
    NAMED
        .iter()
        .map(|(key, name)| (*key, named(name), repeatable(name)))
        .chain(std::iter::once(("r", named("reload_config"), false)))
        .chain(
            DIGITS
                .iter()
                .zip(1..)
                .map(|(key, n)| (*key, numbered("goto_tab", n), false)),
        )
        .chain(
            AZERTY
                .iter()
                .zip(1..)
                .map(|(key, n)| (*key, numbered("goto_tab", n), false)),
        )
        .collect()
}

/// Resizing and moving a pane are pressed several times in a row.
fn repeatable(name: &str) -> bool {
    name.starts_with("resize_") || name.starts_with("move_pane_")
}

/// The default bindings with the user's `keybind`s over them: `unbind` removes the default, an
/// action or a text replaces it.
pub fn bindings_for(config: &Config) -> Vec<(String, Command)> {
    let mut bindings: Vec<(String, Command)> = default_bindings()
        .into_iter()
        .map(|(key, command)| (key.to_owned(), command))
        .collect();
    for (trigger, bind) in &config.keybinds {
        let keystroke = trigger.to_gpui();
        let Ok(parsed) = Keystroke::parse(&keystroke) else {
            continue;
        };
        bindings.retain(|(key, _)| Keystroke::parse(key).ok().as_ref() != Some(&parsed));
        if let Some(command) = command(bind) {
            bindings.push((keystroke, command));
        }
    }
    bindings
}

/// Binds the keys for `config`, replacing every earlier binding: run again on each reload and
/// each keyboard layout change.
pub fn install(cx: &mut App, config: &Config) {
    cx.clear_key_bindings();
    let mapper = cx.keyboard_mapper().clone();
    let table = mapper.get_key_equivalents();
    let bindings = key_bindings(config, &|c| table.and_then(|t| t.get(&c).copied()));
    cx.bind_keys(bindings);
    cx.bind_keys(diff_bindings());
}

/// The diff pane's keys, in both keyboard modes: bare letters, live only where a diff pane has
/// the focus.
pub fn diff_bindings() -> Vec<KeyBinding> {
    const CONTEXT: Option<&str> = Some("DiffView");
    vec![
        KeyBinding::new("j", diff::NextFile, CONTEXT),
        KeyBinding::new("k", diff::PrevFile, CONTEXT),
        KeyBinding::new("n", diff::NextHunk, CONTEXT),
        KeyBinding::new("p", diff::PrevHunk, CONTEXT),
        KeyBinding::new("down", diff::NextLine, CONTEXT),
        KeyBinding::new("up", diff::PrevLine, CONTEXT),
        KeyBinding::new("c", diff::Comment, CONTEXT),
        KeyBinding::new("r", diff::Send, CONTEXT),
        KeyBinding::new("m", diff::OpenMr, CONTEXT),
        KeyBinding::new("g", diff::Refresh, CONTEXT),
        KeyBinding::new("escape", diff::Close, CONTEXT),
    ]
}

/// The key bindings for `config`. A default binding moves to the key at the same place on the
/// current layout, as Ghostty's physical keys do (`cmd-1` is `cmd-&` on a French Mac); a
/// user's `keybind` stays the character it names.
pub fn key_bindings(config: &Config, equivalent: &dyn Fn(char) -> Option<char>) -> Vec<KeyBinding> {
    let defaults = default_bindings();
    bindings_for(config)
        .into_iter()
        .filter_map(|(key, command)| {
            let is_default = defaults.iter().any(|(k, _)| *k == key);
            let key = if is_default {
                on_layout(&key, equivalent)
            } else {
                key
            };
            KeyBinding::load(
                &key,
                command.into_action(),
                None,
                false,
                None,
                &DummyKeyboardMapper,
            )
            .ok()
        })
        .collect()
}

/// `keystroke` with its key, when one character, swapped for the layout's equivalent.
fn on_layout(keystroke: &str, equivalent: &dyn Fn(char) -> Option<char>) -> String {
    let (mods, key) = match keystroke.rsplit_once('-') {
        // `cmd--` would split on its own key: only a key after a dash is a key.
        Some((mods, "")) => (keystroke.strip_suffix('-').unwrap_or(mods), "-"),
        Some((mods, key)) => (mods, key),
        None => ("", keystroke),
    };
    let mut chars = key.chars();
    match (chars.next().and_then(equivalent), chars.next()) {
        (Some(to), None) if mods.is_empty() => to.to_string(),
        (Some(to), None) => format!("{mods}-{to}"),
        _ => keystroke.to_owned(),
    }
}

/// A key as macOS menus show it: `cmd-shift-d` is `⇧⌘D`.
pub fn key_label(keystroke: &str) -> String {
    key_parts(keystroke).concat()
}

/// A key as caps, in the menus' order: `cmd-shift-a` is `⇧` `⌘` `A`. A keystroke GPUI cannot
/// parse is one cap as written.
pub fn key_parts(keystroke: &str) -> Vec<String> {
    let Ok(k) = Keystroke::parse(keystroke) else {
        return vec![keystroke.to_owned()];
    };
    let m = k.modifiers;
    [
        (m.control, "⌃"),
        (m.alt, "⌥"),
        (m.shift, "⇧"),
        (m.platform, "⌘"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, sign)| sign.to_owned())
    .chain(std::iter::once(key_sign(&k.key)))
    .collect()
}

fn key_sign(key: &str) -> String {
    match key {
        "enter" => "↩".into(),
        "tab" => "⇥".into(),
        "space" => "Space".into(),
        "escape" => "⎋".into(),
        "backspace" => "⌫".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_owned(),
    }
}

/// The prefix as the pane's chip and the palette show it: `^A` for a ctrl key.
pub fn prefix_label(t: &Trigger) -> String {
    match (t.ctrl, t.alt, t.cmd, t.shift) {
        (true, false, false, false) => format!("^{}", t.key.to_uppercase()),
        _ => key_label(&t.to_gpui()),
    }
}

/// The keys that run each command in the keyboard mode in force, to show them.
pub struct KeymapView {
    keys: Vec<(String, Command)>,
    /// The prefix and the keys after it; None in the default mode.
    prefix: Option<PrefixView>,
}

struct PrefixView {
    /// As caps: `⌃` `A`.
    caps: Vec<String>,
    keys: Vec<(String, Command)>,
}

impl PrefixView {
    /// The first key after the prefix that runs `command`.
    fn key(&self, command: &Command) -> Option<&str> {
        self.keys
            .iter()
            .find(|(_, c)| c == command)
            .map(|(key, _)| key.as_str())
    }
}

impl KeymapView {
    pub fn from_config(config: &Config) -> KeymapView {
        let prefix = Prefix::for_config(config).map(|p| {
            let mut keys: Vec<(String, Command)> = p
                .binds
                .iter()
                .map(|(key, (command, _))| (key.clone(), command.clone()))
                .collect();
            // Shortest first, then letters and digits (`1` before the AZERTY `&` on its key),
            // then by name: one stable pick when two keys run a command.
            keys.sort_by_cached_key(|(key, _)| {
                let plain = key.chars().all(|ch| ch.is_ascii_alphanumeric());
                (key.len(), !plain, key.clone())
            });
            PrefixView {
                caps: key_parts(&p.trigger.to_gpui()),
                keys,
            }
        });
        KeymapView {
            keys: bindings_for(config),
            prefix,
        }
    }

    /// The cmd key that runs `command`, as GPUI spells it.
    fn cmd_key(&self, command: &Command) -> Option<&str> {
        self.keys
            .iter()
            .find(|(_, c)| c == command)
            .map(|(key, _)| key.as_str())
    }

    /// The caps of the one binding to show for `command`: in the prefix mode the prefix then its
    /// key (`⌃` `A` `1`), else, or without a prefix key, the cmd key (`⌘` `1`).
    pub fn caps(&self, command: &Command) -> Option<Vec<String>> {
        let prefixed = self.prefix.as_ref().and_then(|p| {
            p.key(command).map(|key| {
                let key = if key.chars().count() == 1 {
                    vec![key.to_owned()]
                } else {
                    key_parts(key)
                };
                p.caps.iter().cloned().chain(key).collect()
            })
        });
        prefixed.or_else(|| self.cmd_key(command).map(key_parts))
    }

    /// The caps of an action without an argument, named as in `keymap.json`: `new_tab`.
    pub fn action_caps(&self, name: &str) -> Option<Vec<String>> {
        self.caps(&command(&BindAction::Action(name.into(), None))?)
    }

    /// The caps that go to task `number`, 1 to 9.
    pub fn task_caps(&self, number: u8) -> Option<Vec<String>> {
        let n = Some(u32::from(number)).filter(|n| (1..=9).contains(n))?;
        self.caps(&numbered("goto_tab", n))
    }
}

/// Where the prefix machine is.
#[derive(Debug, Clone, PartialEq)]
pub enum PrefixState {
    Idle,
    /// The prefix was pressed: the next key is a command.
    Pending,
    /// A repeatable command ran: its key runs again without the prefix until then.
    Repeat {
        key_until: Instant,
        last: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PrefixOutcome {
    /// Not the machine's: the key goes on as usual.
    PassThrough,
    Consumed,
    Run(Command),
    /// The prefix pressed twice: the program gets the prefix key itself.
    SendPrefix,
}

pub struct Prefix {
    trigger: Trigger,
    binds: HashMap<String, (Command, bool)>,
    state: PrefixState,
    repeat: Duration,
}

impl Prefix {
    /// None in the default mode.
    pub fn for_config(config: &Config) -> Option<Prefix> {
        (config.keymap == KeymapMode::Prefix).then(|| Prefix::from_config(config))
    }

    pub fn from_config(config: &Config) -> Prefix {
        let mut binds = HashMap::new();
        for (key, command, repeat) in prefix_defaults() {
            binds.insert(key.to_owned(), (command, repeat));
        }
        for (trigger, bind) in &config.prefix_binds {
            let key = trigger_key(trigger);
            match command(bind) {
                Some(command) => {
                    let repeat = matches!(bind, BindAction::Action(name, _) if repeatable(name));
                    binds.insert(key, (command, repeat));
                }
                None => {
                    binds.remove(&key);
                }
            }
        }
        Prefix {
            trigger: config.prefix.clone(),
            binds,
            state: PrefixState::Idle,
            repeat: Duration::from_millis(config.prefix_repeat_ms),
        }
    }

    pub fn trigger(&self) -> &Trigger {
        &self.trigger
    }

    /// The keys after the prefix and what they run, in no order.
    pub fn binds(&self) -> impl Iterator<Item = (&str, &Command)> {
        self.binds
            .iter()
            .map(|(key, (command, _))| (key.as_str(), command))
    }

    pub fn is_pending(&self) -> bool {
        self.state == PrefixState::Pending
    }

    pub fn on_key(&mut self, key: &Keystroke, now: Instant) -> PrefixOutcome {
        match std::mem::replace(&mut self.state, PrefixState::Idle) {
            PrefixState::Idle => self.idle(key),
            PrefixState::Pending => {
                if self.is_prefix(key) {
                    return PrefixOutcome::SendPrefix;
                }
                if key.key == "escape" {
                    return PrefixOutcome::Consumed;
                }
                match self.bound(key) {
                    Some((name, (command, repeat))) => {
                        let (command, repeat) = (command.clone(), *repeat);
                        if repeat {
                            self.state = PrefixState::Repeat {
                                key_until: now + self.repeat,
                                last: name,
                            };
                        }
                        PrefixOutcome::Run(command)
                    }
                    // An unbound key cancels and is dropped (tmux).
                    None => PrefixOutcome::Consumed,
                }
            }
            PrefixState::Repeat { key_until, .. } => match self.bound(key) {
                Some((name, (command, true))) if now < key_until => {
                    let command = command.clone();
                    self.state = PrefixState::Repeat {
                        key_until: now + self.repeat,
                        last: name,
                    };
                    PrefixOutcome::Run(command)
                }
                _ => self.idle(key),
            },
        }
    }

    /// The bind for `key`, and its name: the key as pressed, else the character an option key
    /// types (`[` is option-shift-5 on a French Mac).
    fn bound(&self, key: &Keystroke) -> Option<(String, &(Command, bool))> {
        let name = key_name(key);
        if let Some(bind) = self.binds.get(&name) {
            return Some((name, bind));
        }
        let m = key.modifiers;
        let typed = key
            .key_char
            .as_deref()
            .filter(|c| m.alt && !(m.control || m.platform) && printable(c))?;
        self.binds.get(typed).map(|bind| (typed.to_owned(), bind))
    }

    fn idle(&mut self, key: &Keystroke) -> PrefixOutcome {
        if self.is_prefix(key) {
            self.state = PrefixState::Pending;
            PrefixOutcome::Consumed
        } else {
            PrefixOutcome::PassThrough
        }
    }

    fn is_prefix(&self, key: &Keystroke) -> bool {
        Keystroke::parse(&self.trigger.to_gpui())
            .is_ok_and(|t| t.modifiers == key.modifiers && t.key == key.key)
    }
}

/// A printable key without ctrl, alt or cmd is the character it types (so AZERTY's `é` and a
/// shifted `H` match without knowing the layout); anything else is its GPUI keystroke text.
fn key_name(key: &Keystroke) -> String {
    let m = key.modifiers;
    if !(m.control || m.alt || m.platform)
        && let Some(ch) = key.key_char.as_deref().filter(|c| printable(c))
    {
        return ch.to_owned();
    }
    // No character reported (synthetic keys): a single key with shift is its uppercase.
    if !(m.control || m.alt || m.platform) && key.key.chars().count() == 1 {
        return if m.shift {
            key.key.to_uppercase()
        } else {
            key.key.clone()
        };
    }
    let trigger = Trigger {
        key: key.key.clone(),
        ctrl: m.control,
        alt: m.alt,
        shift: m.shift,
        cmd: m.platform,
    };
    trigger.to_gpui()
}

fn printable(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control) && text != " "
}

/// A prefix-bind trigger as `key_name` spells the key.
fn trigger_key(trigger: &Trigger) -> String {
    if !(trigger.ctrl || trigger.alt || trigger.cmd || trigger.shift)
        && trigger.key.chars().count() == 1
    {
        return trigger.key.clone();
    }
    trigger.to_gpui()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::Keystroke;
    use sh1ft_config::{BindAction, Config, Trigger};

    use super::*;
    use crate::window::{
        AddPane, GotoTab, MinimizePane, MovePaneDown, MovePaneLeft, MovePaneRight, MovePaneUp,
        NewTab, NextTab, PrevTab, ReloadConfig, ResizeLeft, RestorePane, SplitRight, Zoom,
    };

    fn key(text: &str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    /// A printable key as AppKit reports it: the character it types.
    fn typed(text: &str, ch: &str) -> Keystroke {
        let mut k = key(text);
        k.key_char = Some(ch.into());
        k
    }

    fn prefix() -> Prefix {
        Prefix::from_config(&Config::default())
    }

    /// On a French AZERTY Mac `[` is option-shift-5: GPUI reports key `5` with alt and the
    /// character `[`. The prefix bind on `[` must still run.
    #[test]
    fn an_option_typed_character_runs_its_prefix_bind() {
        let now = Instant::now();
        let mut p = prefix();
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(
            p.on_key(&typed("alt-5", "["), now),
            PrefixOutcome::Run(named("copy_mode"))
        );
        // A bind on the alt key itself still wins over the character it types.
        let mut config = Config::default();
        config.prefix_binds.push((
            sh1ft_config::Trigger::parse("alt-x").unwrap(),
            sh1ft_config::BindAction::Action("zoom".into(), None),
        ));
        let mut p = Prefix::from_config(&config);
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(
            p.on_key(&typed("alt-x", "≈"), now),
            PrefixOutcome::Run(named("zoom"))
        );
    }

    fn runs(outcome: PrefixOutcome, action: &dyn gpui::Action) -> bool {
        matches!(outcome, PrefixOutcome::Run(Command::Action(a)) if a.partial_eq(action))
    }

    #[test]
    fn prefix_then_key_runs_its_command() {
        let mut p = prefix();
        let now = Instant::now();
        assert_eq!(p.on_key(&key("ctrl-a"), now), PrefixOutcome::Consumed);
        assert!(p.is_pending());
        assert!(runs(p.on_key(&typed("-", "-"), now), &SplitRight));
        assert!(!p.is_pending());
        assert_eq!(p.on_key(&typed("-", "-"), now), PrefixOutcome::PassThrough);
    }

    #[test]
    fn prefix_twice_sends_the_prefix() {
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(p.on_key(&key("ctrl-a"), now), PrefixOutcome::SendPrefix);
        assert!(!p.is_pending());
    }

    #[test]
    fn unknown_key_after_prefix_is_dropped() {
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(p.on_key(&typed("q", "q"), now), PrefixOutcome::Consumed);
        assert_eq!(p.on_key(&typed("q", "q"), now), PrefixOutcome::PassThrough);
    }

    #[test]
    fn escape_cancels() {
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(p.on_key(&key("escape"), now), PrefixOutcome::Consumed);
        assert!(!p.is_pending());
        assert_eq!(p.on_key(&key("escape"), now), PrefixOutcome::PassThrough);
    }

    #[test]
    fn repeatable_key_works_again_inside_the_window_and_not_after() {
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        let big_h = typed("shift-h", "H");
        assert!(runs(p.on_key(&big_h, now), &ResizeLeft));
        let soon = now + Duration::from_millis(300);
        assert!(
            runs(p.on_key(&big_h, soon), &ResizeLeft),
            "repeat, no prefix"
        );
        // Each repeat opens the window again from its own time.
        let later = soon + Duration::from_millis(400);
        assert!(runs(p.on_key(&big_h, later), &ResizeLeft));
        let after = later + Duration::from_millis(600);
        assert_eq!(p.on_key(&big_h, after), PrefixOutcome::PassThrough);
        // Another key ends the window and passes through.
        p.on_key(&key("ctrl-a"), after);
        p.on_key(&big_h, after);
        assert_eq!(
            p.on_key(&typed("x", "x"), after),
            PrefixOutcome::PassThrough
        );
        assert_eq!(p.on_key(&big_h, after), PrefixOutcome::PassThrough);
        // A key that is not repeatable opens no window.
        p.on_key(&key("ctrl-a"), after);
        assert!(runs(p.on_key(&typed("z", "z"), after), &Zoom));
        assert_eq!(
            p.on_key(&typed("z", "z"), after),
            PrefixOutcome::PassThrough
        );
    }

    #[test]
    fn azerty_digits_select_tabs() {
        let mut p = prefix();
        let now = Instant::now();
        // AZERTY: the key in the `2` position types `é`.
        p.on_key(&key("ctrl-a"), now);
        assert!(runs(p.on_key(&typed("é", "é"), now), &GotoTab(1)));
        p.on_key(&key("ctrl-a"), now);
        assert!(runs(p.on_key(&typed("ç", "ç"), now), &GotoTab(8)));
        p.on_key(&key("ctrl-a"), now);
        assert!(runs(p.on_key(&typed("1", "1"), now), &GotoTab(0)));
    }

    /// Tasks are numbered 1 to 9: no key and no binding goes to a tenth.
    #[test]
    fn goto_tab_stops_at_nine() {
        assert!(action("goto_tab", Some(9)).is_some());
        assert!(action("goto_tab", Some(10)).is_none());
        let keys: Vec<&str> = prefix_defaults().into_iter().map(|(k, _, _)| k).collect();
        assert!(!keys.contains(&"0") && !keys.contains(&"à"), "{keys:?}");
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        assert_eq!(p.on_key(&typed("0", "0"), now), PrefixOutcome::Consumed);
    }

    /// Taking the task browser's page has its own key: `zoom` keeps `cmd-shift-enter`.
    #[test]
    fn the_browser_control_key_leaves_zoom_alone() {
        let us = key_bindings(&Config::default(), &|_| None);
        assert!(fires(&us, "cmd-alt-enter", &ToggleControl));
        assert!(fires(&us, "cmd-shift-enter", &Zoom));
        assert!(!fires(&us, "escape", &ToggleControl));
    }

    #[test]
    fn default_keys_minimize_add_and_restore() {
        let us = key_bindings(&Config::default(), &|_| None);
        assert!(fires(&us, "cmd-shift-m", &MinimizePane));
        assert!(fires(&us, "cmd-alt-s", &AddPane));
        assert!(fires(&us, "cmd-alt-1", &RestorePane(0)));
        assert!(fires(&us, "cmd-alt-3", &RestorePane(2)));
        assert!(fires(&us, "cmd-alt-9", &RestorePane(8)));
        assert!(fires(&us, "cmd-b", &ToggleSidebar));
        let keys: HashMap<&str, Command> = prefix_defaults()
            .into_iter()
            .map(|(key, command, _)| (key, command))
            .collect();
        assert_eq!(keys["+"], named("add_pane"));
        assert_eq!(keys["m"], named("minimize_pane"));
    }

    #[test]
    fn default_keys_move_the_pane() {
        let us = key_bindings(&Config::default(), &|_| None);
        assert!(fires(&us, "cmd-alt-shift-left", &MovePaneLeft));
        assert!(fires(&us, "cmd-alt-shift-down", &MovePaneDown));
        assert!(fires(&us, "cmd-alt-shift-up", &MovePaneUp));
        assert!(fires(&us, "cmd-alt-shift-right", &MovePaneRight));
        let keys: HashMap<&str, (Command, bool)> = prefix_defaults()
            .into_iter()
            .map(|(key, command, repeat)| (key, (command, repeat)))
            .collect();
        for (key, name) in [
            ("ctrl-h", "move_pane_left"),
            ("ctrl-j", "move_pane_down"),
            ("ctrl-k", "move_pane_up"),
            ("ctrl-l", "move_pane_right"),
        ] {
            assert_eq!(keys[key], (named(name), true), "{key}");
        }
    }

    #[test]
    fn a_prefix_move_key_repeats_without_the_prefix() {
        let mut p = prefix();
        let now = Instant::now();
        p.on_key(&key("ctrl-a"), now);
        assert!(runs(p.on_key(&key("ctrl-l"), now), &MovePaneRight));
        let soon = now + Duration::from_millis(300);
        assert!(runs(p.on_key(&key("ctrl-l"), soon), &MovePaneRight));
    }

    /// With cmd down, GPUI on macOS names the key by what cmd alone types on the layout, alt left
    /// out (`parse_keystroke` in its `platform/mac/events.rs`): cmd-alt with the `1` key is
    /// `cmd-alt-&` on a French Mac, as cmd with it is `cmd-&`. The binding moves there too.
    #[test]
    fn azerty_restore_keys_follow_the_layout() {
        let fr = key_bindings(&Config::default(), &french);
        assert!(fires(&fr, "cmd-alt-&", &RestorePane(0)));
        assert!(fires(&fr, "cmd-alt-é", &RestorePane(1)));
        assert!(fires(&fr, "cmd-&", &GotoTab(0)));
        assert!(fires(&fr, "cmd-alt-s", &AddPane));
        assert!(fires(&fr, "cmd-shift-m", &MinimizePane));
        assert!(!fires(&fr, "cmd-alt-1", &RestorePane(0)), "the key moved");
    }

    #[test]
    fn keys_without_prefix_pass_through() {
        let mut p = prefix();
        let now = Instant::now();
        for k in [
            typed("c", "c"),
            key("ctrl-b"),
            key("enter"),
            typed("-", "-"),
        ] {
            assert_eq!(p.on_key(&k, now), PrefixOutcome::PassThrough);
        }
    }

    #[test]
    fn user_prefix_bind_overrides_a_default() {
        let config = Config {
            prefix: Trigger::parse("ctrl-b").unwrap(),
            prefix_binds: vec![
                (
                    Trigger::parse("c").unwrap(),
                    BindAction::Action("zoom".into(), None),
                ),
                (Trigger::parse("x").unwrap(), BindAction::Unbind),
                (
                    Trigger::parse("t").unwrap(),
                    BindAction::Text("hello".into()),
                ),
            ],
            ..Config::default()
        };
        let mut p = Prefix::from_config(&config);
        let now = Instant::now();
        assert_eq!(p.on_key(&key("ctrl-a"), now), PrefixOutcome::PassThrough);
        p.on_key(&key("ctrl-b"), now);
        assert!(runs(p.on_key(&typed("c", "c"), now), &Zoom));
        p.on_key(&key("ctrl-b"), now);
        assert_eq!(p.on_key(&typed("x", "x"), now), PrefixOutcome::Consumed);
        p.on_key(&key("ctrl-b"), now);
        assert_eq!(
            p.on_key(&typed("t", "t"), now),
            PrefixOutcome::Run(Command::Text("hello".into()))
        );
        p.on_key(&key("ctrl-b"), now);
        assert!(
            runs(p.on_key(&typed("-", "-"), now), &SplitRight),
            "other defaults stay"
        );
    }

    /// The spec's default shortcuts, each bound exactly once.
    #[test]
    fn default_bindings_cover_every_spec_shortcut() {
        let spec = [
            "cmd-t",
            "cmd-w",
            "cmd-shift-w",
            "cmd-d",
            "cmd-shift-d",
            "cmd-alt-left",
            "cmd-alt-down",
            "cmd-alt-up",
            "cmd-alt-right",
            "cmd-ctrl-left",
            "cmd-ctrl-down",
            "cmd-ctrl-up",
            "cmd-ctrl-right",
            "cmd-shift-enter",
            "cmd-}",
            "cmd-{",
            "ctrl-tab",
            "ctrl-shift-tab",
            "cmd-1",
            "cmd-2",
            "cmd-3",
            "cmd-4",
            "cmd-5",
            "cmd-6",
            "cmd-7",
            "cmd-8",
            "cmd-9",
            "cmd-f",
            "cmd-shift-c",
            "cmd-shift-p",
            "cmd-c",
            "cmd-v",
            "cmd-,",
            "cmd-<",
            "cmd-q",
            "cmd-shift-a",
            "cmd-alt-s",
            "cmd-shift-m",
            "cmd-alt-1",
            "cmd-alt-2",
            "cmd-alt-3",
            "cmd-alt-4",
            "cmd-alt-5",
            "cmd-alt-6",
            "cmd-alt-7",
            "cmd-alt-8",
            "cmd-alt-9",
            "cmd-b",
            "cmd-alt-enter",
            "cmd-alt-shift-left",
            "cmd-alt-shift-down",
            "cmd-alt-shift-up",
            "cmd-alt-shift-right",
        ];
        let bound: Vec<Keystroke> = default_bindings().iter().map(|(k, _)| key(k)).collect();
        for shortcut in spec {
            let n = bound.iter().filter(|k| **k == key(shortcut)).count();
            assert_eq!(n, 1, "{shortcut} bound {n} times");
        }
        assert_eq!(bound.len(), spec.len(), "no binding outside the spec");
    }

    #[test]
    fn the_config_and_the_app_know_the_same_actions() {
        for name in sh1ft_config::ACTIONS {
            let arg = matches!(*name, "goto_tab" | "restore_pane").then_some(1);
            assert!(action(name, arg).is_some(), "{name} does nothing here");
        }
        for name in [
            "next_waiting",
            "keep_awake",
            "toggle_sidebar",
            "move_pane_left",
            "move_pane_down",
            "move_pane_up",
            "move_pane_right",
            "toggle_control",
        ] {
            assert!(
                sh1ft_config::ACTIONS.contains(&name),
                "{name} cannot be bound"
            );
        }
    }

    #[test]
    fn the_sidebar_keys_after_the_prefix() {
        let keys: HashMap<&str, Command> = prefix_defaults()
            .into_iter()
            .map(|(key, command, _)| (key, command))
            .collect();
        assert_eq!(keys["a"], named("next_waiting"));
        assert!(!keys.contains_key("s") && !keys.contains_key("b"));
    }

    #[test]
    fn user_keybind_unbind_removes_a_default() {
        let config = Config {
            keybinds: vec![
                (Trigger::parse("cmd-d").unwrap(), BindAction::Unbind),
                (
                    Trigger::parse("shift-enter").unwrap(),
                    BindAction::Text("\\\n".into()),
                ),
            ],
            ..Config::default()
        };
        let bindings = bindings_for(&config);
        let has = |k: &str| bindings.iter().any(|(s, _)| key(s) == key(k));
        assert!(!has("cmd-d"));
        assert!(has("cmd-shift-d"));
        assert!(has("shift-enter"));
    }

    #[test]
    fn key_parts_split_a_binding_into_caps() {
        assert_eq!(key_parts("cmd-shift-a"), ["⇧", "⌘", "A"]);
        assert_eq!(key_parts("cmd-1"), ["⌘", "1"]);
        assert_eq!(key_parts("ctrl-alt-cmd-s"), ["⌃", "⌥", "⌘", "S"]);
        assert_eq!(key_parts("not a key"), ["not a key"]);
    }

    #[test]
    fn a_prefix_binding_shows_the_prefix_then_the_key() {
        let mut config = Config {
            keymap: sh1ft_config::KeymapMode::Prefix,
            ..Config::default()
        };
        let goto_1 = numbered("goto_tab", 1);
        // The digit, not the AZERTY key on the same row.
        assert_eq!(
            KeymapView::from_config(&config).caps(&goto_1),
            Some(vec!["⌃".into(), "A".into(), "1".into()])
        );
        // A command without a prefix key keeps its cmd key.
        assert_eq!(
            KeymapView::from_config(&config).caps(&named("settings")),
            Some(vec!["⌘".into(), ",".into()])
        );
        config.keymap = sh1ft_config::KeymapMode::Default;
        assert_eq!(
            KeymapView::from_config(&config).caps(&goto_1),
            Some(vec!["⌘".into(), "1".into()])
        );
    }

    #[test]
    fn caps_follow_a_rebound_key() {
        let mut config = Config::default();
        config.keybinds.push((
            Trigger::parse("ctrl-shift-n").unwrap(),
            BindAction::Action("new_tab".into(), None),
        ));
        config
            .keybinds
            .push((Trigger::parse("cmd-t").unwrap(), BindAction::Unbind));
        assert_eq!(
            KeymapView::from_config(&config).caps(&named("new_tab")),
            Some(vec!["⌃".into(), "⇧".into(), "N".into()])
        );
        config
            .keybinds
            .push((Trigger::parse("ctrl-shift-n").unwrap(), BindAction::Unbind));
        assert_eq!(
            KeymapView::from_config(&config).caps(&named("new_tab")),
            None
        );
    }

    /// The French layout's key equivalents GPUI reads on macOS, for the keys sh1ft binds.
    fn french(c: char) -> Option<char> {
        [('1', '&'), ('2', 'é'), ('{', '¨'), ('}', '*'), ('<', '.')]
            .into_iter()
            .find_map(|(from, to)| (from == c).then_some(to))
    }

    fn fires(bindings: &[KeyBinding], typed: &str, action: &dyn gpui::Action) -> bool {
        let typed = key(typed);
        bindings.iter().any(|b| {
            b.match_keystrokes(std::slice::from_ref(&typed)) == Some(false)
                && b.action().partial_eq(action)
        })
    }

    /// GPUI reports cmd-shift-] as cmd-} and, on a French Mac, cmd with the & key as cmd-&.
    #[test]
    fn default_shortcuts_fire_as_gpui_reports_them_on_us_and_french_layouts() {
        let us = key_bindings(&Config::default(), &|_| None);
        assert!(fires(&us, "cmd-}", &NextTab));
        assert!(fires(&us, "cmd-{", &PrevTab));
        assert!(fires(&us, "cmd-<", &ReloadConfig));
        assert!(fires(&us, "cmd-1", &GotoTab(0)));
        let fr = key_bindings(&Config::default(), &french);
        assert!(fires(&fr, "cmd-&", &GotoTab(0)));
        assert!(fires(&fr, "cmd-é", &GotoTab(1)));
        assert!(fires(&fr, "cmd-*", &NextTab));
        assert!(fires(&fr, "cmd-¨", &PrevTab));
        assert!(fires(&fr, "cmd-.", &ReloadConfig));
        assert!(fires(&fr, "cmd-t", &NewTab));
        assert!(fires(&fr, "cmd-,", &crate::window::OpenSettings));
    }
}
