//! Key triggers in GPUI's syntax, and what a binding does.

/// The action names `keymap.json` accepts.
pub const ACTIONS: &[&str] = &[
    "new_tab",
    "close_pane",
    "close_tab",
    "split_right",
    "split_down",
    "focus_left",
    "focus_down",
    "focus_up",
    "focus_right",
    "resize_left",
    "resize_down",
    "resize_up",
    "resize_right",
    "zoom",
    "next_tab",
    "prev_tab",
    "goto_tab",
    "copy_mode",
    "search",
    "palette",
    "copy",
    "paste",
    "reload_config",
    "open_config",
    "open_keymap",
    "settings",
    "quit",
    "next_waiting",
    "keep_awake",
    "show_diff",
    "add_pane",
    "minimize_pane",
    "restore_pane",
    "toggle_sidebar",
    "move_pane_left",
    "move_pane_down",
    "move_pane_up",
    "move_pane_right",
    "toggle_control",
];

/// The actions that take a number from 1 to 9: `["goto_tab", 3]`, `["restore_pane", 1]`.
pub const NUMBERED: &[&str] = &["goto_tab", "restore_pane"];

/// GPUI's names for the keys that are not one character.
pub const KEY_NAMES: &[&str] = &[
    "enter",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "insert",
    "left",
    "right",
    "up",
    "down",
    "home",
    "end",
    "pageup",
    "pagedown",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
];

/// A key with its modifiers. `key` is GPUI's name for named keys (`enter`, `left`), and the
/// character itself for a single character, case kept (`H`, `é`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Trigger {
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
}

impl Trigger {
    /// `cmd-shift-p`, `ctrl-a`, `alt-enter`, `H`, `é`: modifiers joined by `-`, the key last, so
    /// `cmd--` is cmd and minus, and `-` alone is minus.
    pub fn parse(text: &str) -> Result<Trigger, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty key".into());
        }
        let (mods, key) = if text == "-" {
            ("", "-")
        } else if let Some(mods) = text.strip_suffix("--") {
            (mods, "-")
        } else {
            text.rsplit_once('-').unwrap_or(("", text))
        };
        if key.is_empty() {
            return Err(format!("no key in {text:?}"));
        }
        let mut trigger = Trigger {
            key: String::new(),
            ctrl: false,
            alt: false,
            shift: false,
            cmd: false,
        };
        for m in mods.split('-').filter(|m| !m.is_empty()) {
            match m {
                "ctrl" => trigger.ctrl = true,
                "alt" => trigger.alt = true,
                "shift" => trigger.shift = true,
                "cmd" => trigger.cmd = true,
                other => {
                    return Err(format!(
                        "unknown modifier {other:?} in {text:?}: cmd, ctrl, alt or shift"
                    ));
                }
            }
        }
        if key.chars().count() != 1 && !KEY_NAMES.contains(&key) {
            return Err(format!("unknown key {key:?} in {text:?}"));
        }
        trigger.key = key.to_owned();
        Ok(trigger)
    }

    /// GPUI's keystroke text: `ctrl-alt-shift-cmd-<key>`; an uppercase letter is `shift-<lower>`.
    pub fn to_gpui(&self) -> String {
        let mut key = self.key.clone();
        let mut shift = self.shift;
        if key.chars().count() == 1 && key.chars().all(|c| c.is_ascii_uppercase()) {
            key = key.to_ascii_lowercase();
            shift = true;
        }
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (shift, "shift-"),
            (self.cmd, "cmd-"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(&key);
        out
    }
}

/// What a binding does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindAction {
    /// One of [`ACTIONS`], with its argument for one of [`NUMBERED`] (`["goto_tab", 3]`).
    Action(String, Option<u32>),
    /// Text sent to the program (`["send_text", "ls\n"]`).
    Text(String),
    /// Removes the default binding of the key (`null`).
    Unbind,
}
