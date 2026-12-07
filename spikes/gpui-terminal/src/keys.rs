//! GPUI keystroke to terminal bytes. Spike-grade: fixed xterm sequences, no
//! keyboard modes (application cursor keys, kitty protocol). The product should
//! use libghostty-vt's key encoder instead.

use gpui::Keystroke;

pub fn encode(keystroke: &Keystroke) -> Option<Vec<u8>> {
    let mods = &keystroke.modifiers;
    if mods.platform {
        return None; // cmd-* belongs to the app
    }
    let named: Option<&[u8]> = match keystroke.key.as_str() {
        "enter" => Some(b"\r"),
        "backspace" => Some(b"\x7f"),
        "tab" if mods.shift => Some(b"\x1b[Z"),
        "tab" => Some(b"\t"),
        "escape" => Some(b"\x1b"),
        "up" => Some(b"\x1b[A"),
        "down" => Some(b"\x1b[B"),
        "right" => Some(b"\x1b[C"),
        "left" => Some(b"\x1b[D"),
        "home" => Some(b"\x1b[H"),
        "end" => Some(b"\x1b[F"),
        "pageup" => Some(b"\x1b[5~"),
        "pagedown" => Some(b"\x1b[6~"),
        "delete" => Some(b"\x1b[3~"),
        _ => None,
    };
    if let Some(bytes) = named {
        return Some(bytes.to_vec());
    }
    if mods.control {
        let key = keystroke.key.as_bytes();
        if key.len() == 1 && key[0].is_ascii_alphabetic() {
            return Some(vec![key[0].to_ascii_lowercase() & 0x1f]);
        }
        return None;
    }
    let text = match keystroke.key.as_str() {
        "space" => " ".to_string(),
        _ => keystroke.key_char.clone()?,
    };
    // On macOS, Option composes characters ("[" is option-5 on AZERTY): send
    // what it typed. Only when it typed the bare key itself, treat it as Meta.
    if mods.alt && text == keystroke.key {
        let mut out = vec![0x1b];
        out.extend_from_slice(text.as_bytes());
        return Some(out);
    }
    Some(text.into_bytes())
}
