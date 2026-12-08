//! Keys and paste, encoded the way the program asked (cursor modes, kitty flags, bracketed paste).

use libghostty_vt::key::{Action, Encoder, Event, Key, Mods};
use libghostty_vt::paste;

use crate::TerminalModel;

/// A key press as GPUI reports it: `key` is the key without modifiers (`"5"`, `"up"`), `key_char`
/// the character it typed with them (`"["` for Option-5 on a French layout).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyInput {
    pub key: String,
    pub key_char: Option<String>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
}

impl TerminalModel {
    /// The bytes for a key press; `None` for shortcuts that belong to the app (Cmd).
    pub fn encode_key(&mut self, input: &KeyInput) -> Option<Vec<u8>> {
        if input.cmd {
            return None;
        }
        // Option composes characters on macOS, and keeps them (option+5 types `[` on a French
        // layout). Option+space composes a no-break space: take it as alt+space instead.
        let option_space = input.alt && input.key == "space";
        let kitty = self
            .terminal
            .kitty_keyboard_flags()
            .is_ok_and(|flags| !flags.is_empty());
        if option_space && !input.ctrl && !kitty {
            return Some(b"\x1b ".to_vec());
        }
        // Only when Option typed the bare key itself does it act as Meta: libghostty-vt sends
        // nothing for that with option-as-alt off.
        if input.alt && !input.ctrl && input.key_char.as_deref() == Some(input.key.as_str()) {
            let mut bytes = vec![0x1b];
            bytes.extend_from_slice(input.key.as_bytes());
            return Some(bytes);
        }
        let mut mods = Mods::empty();
        mods.set(Mods::CTRL, input.ctrl);
        mods.set(Mods::SHIFT, input.shift);
        // GPUI reports Enter, Tab and Space with a control or blank `key_char` even under
        // modifiers: like Ghostty's macOS app, send no text for control characters so the
        // encoder keeps the modifiers (Shift+Enter under kitty keys is `CSI 13;2u`, not CR).
        let text = input
            .key_char
            .as_deref()
            .filter(|t| !input.ctrl && !option_space && !t.chars().any(char::is_control));
        // A composed character already used Option up.
        mods.set(Mods::ALT, input.alt && text.is_none());
        let mut consumed = Mods::empty();
        if text.is_some() {
            consumed.set(Mods::SHIFT, input.shift);
        }
        let mut event = Event::new().ok()?;
        event
            .set_action(Action::Press)
            .set_key(key_for(&input.key))
            .set_mods(mods)
            .set_consumed_mods(consumed)
            .set_utf8(text);
        let unshifted = if input.key == "space" {
            Some(' ')
        } else {
            single_char(&input.key)
        };
        if let Some(c) = unshifted {
            event.set_unshifted_codepoint(c);
        }
        let mut encoder = Encoder::new().ok()?;
        encoder.set_options_from_terminal(&self.terminal);
        let mut bytes = Vec::new();
        encoder.encode_to_vec(&event, &mut bytes).ok()?;
        (!bytes.is_empty()).then_some(bytes)
    }

    /// Pasted text: control bytes neutralized, bracketed when the program asked for it.
    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.bracketed_paste();
        let mut data = text.as_bytes().to_vec();
        let mut out = vec![0; data.len() + 16];
        match paste::encode(&mut data, bracketed, &mut out) {
            Ok(written) => {
                out.truncate(written);
                out
            }
            Err(_) => Vec::new(),
        }
    }
}

fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

/// GPUI key names to physical keys.
fn key_for(name: &str) -> Key {
    match name {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "escape" => Key::Escape,
        "space" | " " => Key::Space,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        "`" => Key::Backquote,
        "\\" => Key::Backslash,
        "[" => Key::BracketLeft,
        "]" => Key::BracketRight,
        "," => Key::Comma,
        "=" => Key::Equal,
        "-" => Key::Minus,
        "." => Key::Period,
        "'" => Key::Quote,
        ";" => Key::Semicolon,
        "/" => Key::Slash,
        other => single_char(other).map_or(Key::Unidentified, char_key),
    }
}

fn char_key(c: char) -> Key {
    const LETTERS: [Key; 26] = [
        Key::A,
        Key::B,
        Key::C,
        Key::D,
        Key::E,
        Key::F,
        Key::G,
        Key::H,
        Key::I,
        Key::J,
        Key::K,
        Key::L,
        Key::M,
        Key::N,
        Key::O,
        Key::P,
        Key::Q,
        Key::R,
        Key::S,
        Key::T,
        Key::U,
        Key::V,
        Key::W,
        Key::X,
        Key::Y,
        Key::Z,
    ];
    const DIGITS: [Key; 10] = [
        Key::Digit0,
        Key::Digit1,
        Key::Digit2,
        Key::Digit3,
        Key::Digit4,
        Key::Digit5,
        Key::Digit6,
        Key::Digit7,
        Key::Digit8,
        Key::Digit9,
    ];
    match c.to_ascii_lowercase() {
        l @ 'a'..='z' => LETTERS[(l as u8 - b'a') as usize],
        d @ '0'..='9' => DIGITS[(d as u8 - b'0') as usize],
        _ => Key::Unidentified,
    }
}

#[cfg(test)]
mod tests {
    use crate::{KeyInput, TerminalModel};

    fn model() -> TerminalModel {
        TerminalModel::new(20, 5, 0).unwrap()
    }

    fn key(key: &str, key_char: Option<&str>) -> KeyInput {
        KeyInput {
            key: key.into(),
            key_char: key_char.map(Into::into),
            ..KeyInput::default()
        }
    }

    #[test]
    fn ctrl_c_is_etx() {
        let input = KeyInput {
            ctrl: true,
            ..key("c", None)
        };
        assert_eq!(model().encode_key(&input), Some(vec![0x03]));
    }

    #[test]
    fn enter_is_cr() {
        // GPUI on macOS reports Enter with `key_char` "\n", Tab "\t", Space " ", modifiers or not.
        assert_eq!(
            model().encode_key(&key("enter", Some("\n"))),
            Some(b"\r".to_vec())
        );
    }

    #[test]
    fn shift_enter_keeps_shift_under_kitty_keys() {
        let mut m = model();
        m.feed(b"\x1b[>1u");
        let input = KeyInput {
            shift: true,
            ..key("enter", Some("\n"))
        };
        assert_eq!(m.encode_key(&input), Some(b"\x1b[13;2u".to_vec()));
    }

    #[test]
    fn option_enter_keeps_alt_under_kitty_keys() {
        let mut m = model();
        m.feed(b"\x1b[>1u");
        let input = KeyInput {
            alt: true,
            ..key("enter", Some("\n"))
        };
        assert_eq!(m.encode_key(&input), Some(b"\x1b[13;3u".to_vec()));
    }

    #[test]
    fn tab_and_space_are_themselves() {
        assert_eq!(
            model().encode_key(&key("tab", Some("\t"))),
            Some(b"\t".to_vec())
        );
        assert_eq!(
            model().encode_key(&key("space", Some(" "))),
            Some(b" ".to_vec())
        );
    }

    #[test]
    fn plain_letter_is_itself() {
        assert_eq!(
            model().encode_key(&key("a", Some("a"))),
            Some(b"a".to_vec())
        );
    }

    #[test]
    fn option_composed_bracket() {
        let input = KeyInput {
            alt: true,
            ..key("5", Some("["))
        };
        assert_eq!(model().encode_key(&input), Some(b"[".to_vec()));
    }

    #[test]
    fn option_bare_is_meta() {
        let input = KeyInput {
            alt: true,
            ..key("b", Some("b"))
        };
        assert_eq!(model().encode_key(&input), Some(b"\x1bb".to_vec()));
    }

    #[test]
    fn arrow_follows_cursor_mode() {
        let mut m = model();
        assert_eq!(m.encode_key(&key("up", None)), Some(b"\x1b[A".to_vec()));
        m.feed(b"\x1b[?1h");
        assert_eq!(m.encode_key(&key("up", None)), Some(b"\x1bOA".to_vec()));
    }

    #[test]
    fn cmd_is_app() {
        let input = KeyInput {
            cmd: true,
            ..key("c", Some("c"))
        };
        assert_eq!(model().encode_key(&input), None);
    }

    #[test]
    fn paste_plain_turns_newlines_into_cr() {
        assert_eq!(model().encode_paste("a\nb"), b"a\rb".to_vec());
    }

    #[test]
    fn paste_bracketed_when_enabled() {
        let mut m = model();
        m.feed(b"\x1b[?2004h");
        assert_eq!(m.encode_paste("hi"), b"\x1b[200~hi\x1b[201~".to_vec());
    }
}
