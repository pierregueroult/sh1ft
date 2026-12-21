//! The owner's input, in page CSS pixels, as CDP `Input` commands.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
        }
    }
}

/// One input of the owner. `modifiers` is CDP's bit field: Alt 1, Ctrl 2, Meta 4, Shift 8.
/// `key` and `code` are the DOM `KeyboardEvent` values (`"a"`, `"KeyA"`); `text` is what a
/// key down types, `None` for a key that types nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum OwnerInput {
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseDown {
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    },
    MouseUp {
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    Key {
        down: bool,
        key: String,
        code: String,
        text: Option<String>,
        modifiers: u8,
    },
    /// Typed at once, as an input method commits it.
    Text(String),
}

impl OwnerInput {
    /// The CDP method and its params.
    pub(crate) fn command(&self) -> (&'static str, Value) {
        match self {
            Self::MouseMove { x, y } => (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
            ),
            Self::MouseDown {
                x,
                y,
                button,
                clicks,
            } => mouse("mousePressed", *x, *y, *button, *clicks),
            Self::MouseUp {
                x,
                y,
                button,
                clicks,
            } => mouse("mouseReleased", *x, *y, *button, *clicks),
            Self::Wheel { x, y, dx, dy } => (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
            ),
            Self::Key {
                down,
                key,
                code,
                text,
                modifiers,
            } => (
                "Input.dispatchKeyEvent",
                key_event(*down, key, code, text.as_deref(), *modifiers),
            ),
            Self::Text(text) => ("Input.insertText", json!({"text": text})),
        }
    }
}

fn mouse(kind: &str, x: f64, y: f64, button: MouseButton, clicks: u32) -> (&'static str, Value) {
    (
        "Input.dispatchMouseEvent",
        json!({"type": kind, "x": x, "y": y, "button": button.name(), "clickCount": clicks}),
    )
}

/// A key down that types is `keyDown` with its text; one that does not is `rawKeyDown`, so
/// Chromium runs its editing command (Backspace, arrows) from the virtual key code.
fn key_event(down: bool, key: &str, code: &str, text: Option<&str>, modifiers: u8) -> Value {
    let kind = match (down, text) {
        (false, _) => "keyUp",
        (true, Some(_)) => "keyDown",
        (true, None) => "rawKeyDown",
    };
    let mut event = json!({"type": kind, "key": key, "code": code, "modifiers": modifiers});
    if let Some(vk) = virtual_key_code(code) {
        event["windowsVirtualKeyCode"] = vk.into();
    }
    if let (true, Some(text)) = (down, text) {
        event["text"] = text.into();
        event["unmodifiedText"] = text.into();
    }
    if let (true, Some(command)) = (down, editing_command(key, modifiers)) {
        event["commands"] = json!([command]);
    }
    event
}

/// A headless Chromium has no macOS menu to turn Cmd-A, Cmd-C, Cmd-X, Cmd-V, Cmd-Z and
/// Shift-Cmd-Z into editing commands: the key down names its command.
fn editing_command(key: &str, modifiers: u8) -> Option<&'static str> {
    const META: u8 = 4;
    const SHIFT: u8 = 8;
    let command = match (modifiers, key.to_ascii_lowercase().as_str()) {
        (META, "a") => "selectAll",
        (META, "c") => "copy",
        (META, "x") => "cut",
        (META, "v") => "paste",
        (META, "z") => "undo",
        (m, "z") if m == META | SHIFT => "redo",
        _ => return None,
    };
    Some(command)
}

/// The Windows virtual key code Chromium's editing commands read, from the DOM `code`.
fn virtual_key_code(code: &str) -> Option<u32> {
    let named = match code {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" | "NumpadEnter" => 13,
        "Escape" => 27,
        "Space" => 32,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        _ => {
            return one_of(code.strip_prefix("Key"), u8::is_ascii_uppercase)
                .or_else(|| one_of(code.strip_prefix("Digit"), u8::is_ascii_digit));
        }
    };
    Some(named)
}

/// `KeyA` is 65 and `Digit7` is 55: the code's one letter or digit, as ASCII.
fn one_of(rest: Option<&str>, accepted: fn(&u8) -> bool) -> Option<u32> {
    match rest?.as_bytes() {
        [byte] if accepted(byte) => Some(u32::from(*byte)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_is_a_press_then_a_release_with_its_count() {
        let down = OwnerInput::MouseDown {
            x: 12.5,
            y: 40.0,
            button: MouseButton::Left,
            clicks: 2,
        };
        assert_eq!(
            down.command(),
            (
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": 12.5, "y": 40.0, "button": "left", "clickCount": 2})
            )
        );
        let up = OwnerInput::MouseUp {
            x: 12.5,
            y: 40.0,
            button: MouseButton::Right,
            clicks: 1,
        };
        assert_eq!(up.command().1["type"], "mouseReleased");
        assert_eq!(up.command().1["button"], "right");
    }

    #[test]
    fn a_key_that_types_carries_its_text_and_one_that_does_not_is_raw() {
        let typed = OwnerInput::Key {
            down: true,
            key: "b".into(),
            code: "KeyB".into(),
            text: Some("b".into()),
            modifiers: 8,
        };
        assert_eq!(
            typed.command().1,
            json!({"type": "keyDown", "key": "b", "code": "KeyB", "modifiers": 8,
                   "windowsVirtualKeyCode": 66, "text": "b", "unmodifiedText": "b"})
        );
        let backspace = OwnerInput::Key {
            down: true,
            key: "Backspace".into(),
            code: "Backspace".into(),
            text: None,
            modifiers: 0,
        };
        assert_eq!(backspace.command().1["type"], "rawKeyDown");
        assert_eq!(backspace.command().1["windowsVirtualKeyCode"], 8);
        let released = OwnerInput::Key {
            down: false,
            key: "b".into(),
            code: "KeyB".into(),
            text: Some("b".into()),
            modifiers: 0,
        };
        assert_eq!(released.command().1["type"], "keyUp");
        assert!(released.command().1.get("text").is_none());
    }

    #[test]
    fn mac_editing_shortcuts_carry_their_command() {
        let down = |key: &str, modifiers| OwnerInput::Key {
            down: true,
            key: key.into(),
            code: format!("Key{}", key.to_ascii_uppercase()),
            text: None,
            modifiers,
        };
        for (key, modifiers, command) in [
            ("a", 4, "selectAll"),
            ("c", 4, "copy"),
            ("x", 4, "cut"),
            ("v", 4, "paste"),
            ("z", 4, "undo"),
            ("z", 12, "redo"),
            ("Z", 12, "redo"),
        ] {
            assert_eq!(
                down(key, modifiers).command().1["commands"],
                json!([command]),
                "{key} {modifiers}"
            );
        }
        for (key, modifiers) in [("a", 0), ("a", 2), ("a", 5), ("b", 4), ("a", 12)] {
            assert!(
                down(key, modifiers).command().1.get("commands").is_none(),
                "{key} {modifiers}"
            );
        }
        let up = OwnerInput::Key {
            down: false,
            key: "a".into(),
            code: "KeyA".into(),
            text: None,
            modifiers: 4,
        };
        assert!(
            up.command().1.get("commands").is_none(),
            "a key up runs nothing"
        );
    }

    #[test]
    fn virtual_key_codes_come_from_the_code() {
        assert_eq!(virtual_key_code("KeyA"), Some(65));
        assert_eq!(virtual_key_code("Digit7"), Some(55));
        assert_eq!(virtual_key_code("Enter"), Some(13));
        assert_eq!(virtual_key_code("KeyAB"), None);
        assert_eq!(virtual_key_code("Key-"), None);
        assert_eq!(virtual_key_code("Keya"), None);
        assert_eq!(virtual_key_code("DigitA"), None);
        assert_eq!(virtual_key_code("F13"), None);
    }

    #[test]
    fn text_and_wheel() {
        assert_eq!(
            OwnerInput::Text("Hôtel Brumelonde".into()).command(),
            ("Input.insertText", json!({"text": "Hôtel Brumelonde"}))
        );
        let wheel = OwnerInput::Wheel {
            x: 1.0,
            y: 2.0,
            dx: 0.0,
            dy: -120.0,
        };
        assert_eq!(wheel.command().1["type"], "mouseWheel");
        assert_eq!(wheel.command().1["deltaY"], -120.0);
    }
}
