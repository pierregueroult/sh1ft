//! Key triggers and bound actions, in Ghostty's `keybind` syntax.

/// The action names `keybind` and `prefix-bind` accept.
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
    "settings",
    "quit",
    "next_waiting",
    "toggle_sidebar_view",
    "toggle_pin",
    "keep_awake",
];

/// A key with its modifiers. `key` is GPUI's name for named keys (`enter`, `left`, `[`), and the
/// character itself for a single character, case kept (`H`, `é`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Trigger {
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
}

/// Ghostty key names to GPUI's.
fn key_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "enter" | "return" => "enter",
        "escape" | "esc" => "escape",
        "tab" => "tab",
        "space" => "space",
        "backspace" => "backspace",
        "delete" => "delete",
        "left" | "arrow_left" => "left",
        "right" | "arrow_right" => "right",
        "up" | "arrow_up" => "up",
        "down" | "arrow_down" => "down",
        "home" => "home",
        "end" => "end",
        "page_up" => "pageup",
        "page_down" => "pagedown",
        "bracket_left" => "[",
        "bracket_right" => "]",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "minus" => "-",
        "equal" => "=",
        "semicolon" => ";",
        "quote" => "'",
        "grave_accent" | "backquote" => "`",
        "zero" | "digit_0" => "0",
        "one" | "digit_1" => "1",
        "two" | "digit_2" => "2",
        "three" | "digit_3" => "3",
        "four" | "digit_4" => "4",
        "five" | "digit_5" => "5",
        "six" | "digit_6" => "6",
        "seven" | "digit_7" => "7",
        "eight" | "digit_8" => "8",
        "nine" | "digit_9" => "9",
        "f1" => "f1",
        "f2" => "f2",
        "f3" => "f3",
        "f4" => "f4",
        "f5" => "f5",
        "f6" => "f6",
        "f7" => "f7",
        "f8" => "f8",
        "f9" => "f9",
        "f10" => "f10",
        "f11" => "f11",
        "f12" => "f12",
        _ => return None,
    })
}

impl Trigger {
    /// `ctrl+shift+d`, `super+enter`, `H`, `é`. Sequences (`a>b`) and prefixes (`global:`) are
    /// not supported: an error.
    pub fn parse(text: &str) -> Result<Trigger, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty key".into());
        }
        if text.contains('>') && text.len() > 1 {
            return Err(format!("key sequences are not supported: {text}"));
        }
        let mut trigger = Trigger {
            key: String::new(),
            ctrl: false,
            alt: false,
            shift: false,
            cmd: false,
        };
        // `+` alone, or a trailing `++`, is the plus key.
        let (mods, key) = match text.strip_suffix("++") {
            Some(rest) => (rest, "+"),
            None if text == "+" => ("", "+"),
            None => match text.rsplit_once('+') {
                Some((mods, key)) => (mods, key),
                None => ("", text),
            },
        };
        if key.is_empty() {
            return Err(format!("no key in {text:?}"));
        }
        for m in mods.split('+').filter(|m| !m.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => trigger.ctrl = true,
                "alt" | "opt" | "option" => trigger.alt = true,
                "shift" => trigger.shift = true,
                "super" | "cmd" | "command" => trigger.cmd = true,
                other => return Err(format!("unknown modifier {other:?}")),
            }
        }
        trigger.key = if key.chars().count() == 1 {
            key.to_owned()
        } else {
            key_name(&key.to_ascii_lowercase())
                .map(str::to_owned)
                .ok_or_else(|| format!("unknown key {key:?}"))?
        };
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
    /// One of [`ACTIONS`], with its argument (`goto_tab:3`).
    Action(String, Option<u32>),
    /// Bytes sent to the program.
    Text(String),
    /// Removes the default binding of the trigger.
    Unbind,
    /// A Ghostty action sh1ft does not do: kept quiet so a Ghostty config keeps working.
    Ignored(String),
}

impl BindAction {
    /// `strict`: an unknown action is an error (sh1ft's own file), else it is `Ignored`.
    pub fn parse(text: &str, strict: bool) -> Result<BindAction, String> {
        let text = text.trim();
        if text == "unbind" {
            return Ok(BindAction::Unbind);
        }
        if let Some(raw) = text.strip_prefix("text:") {
            return unescape(raw).map(BindAction::Text);
        }
        let (name, arg) = match text.split_once(':') {
            Some((name, arg)) => (name, Some(arg)),
            None => (text, None),
        };
        if !ACTIONS.contains(&name) {
            return if strict {
                Err(format!("unknown action {name:?}"))
            } else {
                Ok(BindAction::Ignored(name.to_owned()))
            };
        }
        let arg = match (name, arg) {
            ("goto_tab", Some(n)) => match n.parse::<u32>() {
                Ok(n @ 1..=10) => Some(n),
                _ => return Err(format!("goto_tab takes 1 to 10, not {n:?}")),
            },
            ("goto_tab", None) => return Err("goto_tab needs a number: goto_tab:3".into()),
            (_, Some(arg)) => return Err(format!("{name} takes no argument, got {arg:?}")),
            (_, None) => None,
        };
        Ok(BindAction::Action(name.to_owned(), arg))
    }
}

/// Splits `trigger=action` at the first `=` that is not the trigger's first character, so `==zoom`
/// binds the `=` key.
pub fn split_binding(text: &str) -> Option<(&str, &str)> {
    let start = text.char_indices().nth(1).map(|(i, _)| i)?;
    let at = text[start..].find('=')? + start;
    Some((&text[..at], &text[at + 1..]))
}

/// Zig string escapes, as Ghostty's `text:` uses them.
pub fn unescape(raw: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('e') => out.push('\x1b'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                let byte = u8::from_str_radix(&hex, 16).map_err(|_| format!("bad \\x{hex}"))?;
                out.push(char::from(byte));
            }
            Some('u') => {
                if chars.next() != Some('{') {
                    return Err("\\u needs braces: \\u{1F600}".into());
                }
                let hex: String = chars.by_ref().take_while(|c| *c != '}').collect();
                let code = u32::from_str_radix(&hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| format!("bad \\u{{{hex}}}"))?;
                out.push(code);
            }
            other => return Err(format!("unknown escape \\{}", other.unwrap_or(' '))),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_zig_forms() {
        assert_eq!(unescape(r"a\x1bb\u{e9}\\\n").unwrap(), "a\x1bbé\\\n");
        assert!(unescape(r"\q").is_err());
    }

    #[test]
    fn split_keeps_an_equal_key() {
        assert_eq!(split_binding("==zoom"), Some(("=", "zoom")));
        assert_eq!(split_binding("ctrl+a=text:="), Some(("ctrl+a", "text:=")));
        assert_eq!(split_binding("x"), None);
    }

    #[test]
    fn plus_key() {
        assert_eq!(Trigger::parse("ctrl++").unwrap().key, "+");
    }
}
