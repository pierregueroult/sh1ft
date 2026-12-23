//! Text a page chose, made safe for an agent's terminal: control characters but newline and tab,
//! and Unicode format characters (bidi overrides, zero-width characters), written as escapes.

use std::borrow::Cow;

/// `s` with every C0 and C1 control character but `\n` and `\t`, and every format character
/// (category Cf), written as `\u{..}` (`\u{202e}`): they can neither move the cursor, ring,
/// reorder what follows them nor hide. Borrowed when there is nothing to escape.
pub fn clean(s: &str) -> Cow<'_, str> {
    if !s.chars().any(escaped) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        if escaped(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// `s` on one line, for the URL, the title and a dialog's message: its line breaks (`\n`, `\r`,
/// U+2028, U+2029) and tabs as spaces, then [`clean`]ed.
pub fn one_line(s: &str) -> String {
    let spaced: String = s
        .chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => ' ',
            c => c,
        })
        .collect();
    clean(&spaced).into_owned()
}

/// `json`, serialized JSON, with the characters [`clean`] escapes written as `\uXXXX` (a
/// surrogate pair past the BMP): serde_json leaves them raw, and they only ever stand inside a
/// string of compact JSON, where such an escape means the same character.
pub fn escape_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if escaped(c) {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether [`clean`] escapes `c`.
fn escaped(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t')) || is_format(c)
}

/// Unicode's format characters (general category Cf, Unicode 16).
fn is_format(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_spaces_every_line_break() {
        assert_eq!(
            one_line("Brumelonde\r\nSpa\u{2028}Hôtel\u{2029}x\ty\u{1b}[2J\u{202e}"),
            "Brumelonde  Spa Hôtel x y\\u{1b}[2J\\u{202e}"
        );
    }

    #[test]
    fn controls_and_format_characters_are_escaped() {
        assert_eq!(
            clean("a\u{202E}b\u{7}c\u{200B}\n\t"),
            "a\\u{202e}b\\u{7}c\\u{200b}\n\t"
        );
        assert_eq!(
            clean("\u{1b}[2J\r\u{7f}\u{85}\u{9b}31m\u{feff}\u{e0041}"),
            "\\u{1b}[2J\\u{d}\\u{7f}\\u{85}\\u{9b}31m\\u{feff}\\u{e0041}"
        );
        // Letters and accents stay; the zero-width joiner is Cf, so it is escaped too.
        assert_eq!(clean("Hôtel Brumelonde"), "Hôtel Brumelonde");
        assert!(matches!(clean("Hôtel Brumelonde"), Cow::Borrowed(_)));
        assert_eq!(clean("a\u{200d}b"), "a\\u{200d}b");
    }

    #[test]
    fn json_escape_covers_the_same_set() {
        let samples = [
            '\u{0}',
            '\u{7}',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{9f}',
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200e}',
            '\u{202e}',
            '\u{2066}',
            '\u{feff}',
            '\u{e0001}',
            '\u{e007f}',
        ];
        for c in samples {
            let text = c.to_string();
            assert_ne!(clean(&text), text, "{c:?} is escaped by clean");
            let escaped = escape_json(&text);
            assert!(escaped.starts_with("\\u"), "{c:?}: {escaped}");
            assert!(!escaped.contains(c), "{c:?}: {escaped}");
        }
        assert_eq!(escape_json("\u{202e}"), "\\u202e");
        assert_eq!(escape_json("\u{e0001}"), "\\udb40\\udc01");
        // What serde_json reads back is the character itself.
        let json = serde_json::to_string("a\u{202e}b\u{e0001}").expect("json");
        let back: String = serde_json::from_str(&escape_json(&json)).expect("parses");
        assert_eq!(back, "a\u{202e}b\u{e0001}");
        // Newlines and tabs stay, as clean keeps them (serde_json escapes them in strings).
        assert_eq!(escape_json("{\"a\":\"\\n\"}"), "{\"a\":\"\\n\"}");
        assert_eq!(escape_json("é\n\t"), "é\n\t");
    }
}
