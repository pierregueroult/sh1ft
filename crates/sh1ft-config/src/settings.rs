//! `settings.json`: its shape, which is also its schema, and how it lands in [`Config`].

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    CellAdjust, Config, CopyOnSelect, CursorStyle, Glass, KeymapMode, ThemeChoice, Trigger,
};

/// sh1ft's settings. Every key is optional: a missing one keeps its default.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The schema this file follows, for editors.
    #[serde(rename = "$schema")]
    pub schema: Option<String>,
    pub font: Font,
    /// One theme by name, or a light and a dark one.
    pub theme: Option<Theme>,
    /// Colors over the theme's.
    pub colors: ColorOverrides,
    pub window: Window,
    pub cursor: Cursor,
    pub clipboard: Clipboard,
    /// Lines kept above the screen, 1 000 to 100 000. Default 10 000.
    pub scrollback_lines: Option<usize>,
    pub keymap: Keymap,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Font {
    /// An installed font family. Default: the system's monospace font.
    pub family: Option<String>,
    /// Points, 4 to 200. Default 13.
    pub size: Option<f32>,
    /// Points to add to each line, or a percentage of it such as "10%". Default 0.
    pub line_height: Option<LineHeight>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LineHeight {
    Points(f32),
    Percent(String),
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Theme {
    /// A theme's name: a file in `themes/` without `.json`, or a built-in one.
    Name(String),
    Pair(ThemePair),
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemePair {
    /// Which side to use. Default "system": follows the macOS appearance.
    pub mode: Option<ThemeMode>,
    /// Default "sh1ft-light".
    pub light: Option<String>,
    /// Default "sh1ft-dark".
    pub dark: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

/// A color, `#rrggbb` or `#rgb`. Read as any text so a wrong one is a problem of its own.
#[derive(Debug, Clone, Deserialize)]
pub struct ColorText(pub String);

impl JsonSchema for ColorText {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Color".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A color, #rrggbb or #rgb.",
            "type": "string",
            "pattern": "^#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$"
        })
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ColorOverrides {
    pub background: Option<ColorText>,
    pub foreground: Option<ColorText>,
    pub cursor: Option<ColorText>,
    pub selection_background: Option<ColorText>,
    pub selection_foreground: Option<ColorText>,
    /// Palette slots by index, "0" to "255".
    pub palette: BTreeMap<String, ColorText>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Window {
    /// The terminals' background opacity, 0 to 1. Default 1.
    pub opacity: Option<f32>,
    /// What shows through a translucent background (opacity below 1). Default "opaque".
    pub background: Option<Background>,
    /// Points around the grid, [horizontal, vertical], 0 to 200. Default [8, 6].
    pub padding: Option<[f32; 2]>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    /// The desktop, sharp.
    Opaque,
    /// The desktop, blurred.
    Blur,
    /// Liquid Glass under each terminal (macOS 26).
    Glass,
    /// The more transparent Liquid Glass (macOS 26).
    GlassClear,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Cursor {
    /// Default "block".
    pub style: Option<CursorShape>,
    /// Default true.
    pub blink: Option<bool>,
    /// 0 to 1. Default 1.
    pub opacity: Option<f32>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    /// Copy the selection to the clipboard as soon as it is made. Default false.
    pub copy_on_select: Option<bool>,
    /// Let programs write the clipboard (OSC 52). Default true.
    pub osc52_write: Option<bool>,
    /// Ask before pasting several lines into a program without bracketed paste. Default true.
    pub paste_protection: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Keymap {
    /// "default": cmd keys. "prefix": tmux-style keys after a prefix, cmd keys kept.
    pub mode: Option<KeymapModeSetting>,
    /// The prefix key, as in keymap.json ("ctrl-a"). Default "ctrl-a".
    pub prefix: Option<String>,
    /// Milliseconds a resize key repeats without the prefix again. Default 500.
    pub repeat_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum KeymapModeSetting {
    Default,
    Prefix,
}

/// Puts the settings in `config`; a value out of its range is a message and keeps the default.
pub(crate) fn apply(settings: Settings, config: &mut Config, problems: &mut Vec<String>) {
    let font = settings.font;
    if font.family.is_some() {
        config.font_family = font.family;
    }
    if let Some(size) = font
        .size
        .and_then(|s| in_range(problems, "font.size", s, 4., 200.))
    {
        config.font_size = size;
    }
    let window = settings.window;
    if let Some(opacity) = window
        .opacity
        .and_then(|o| in_range(problems, "window.opacity", o, 0., 1.))
    {
        config.background_opacity = opacity;
    }
    if let Some([x, y]) = window.padding
        && let (Some(x), Some(y)) = (
            in_range(problems, "window.padding", x, 0., 200.),
            in_range(problems, "window.padding", y, 0., 200.),
        )
    {
        config.padding = (x, y);
    }
    let cursor = settings.cursor;
    if let Some(opacity) = cursor
        .opacity
        .and_then(|o| in_range(problems, "cursor.opacity", o, 0., 1.))
    {
        config.cursor.opacity = opacity;
    }
    if let Some(lines) = settings.scrollback_lines {
        match lines {
            1_000..=100_000 => config.scrollback_lines = lines,
            _ => problems.push(format!(
                "scrollback_lines: {lines} is out of 1000 to 100000"
            )),
        }
    }
    match font.line_height {
        Some(LineHeight::Points(points)) => config.cell_height = CellAdjust::Points(points),
        Some(LineHeight::Percent(text)) => {
            match text.strip_suffix('%').and_then(|p| p.trim().parse().ok()) {
                Some(percent) => config.cell_height = CellAdjust::Percent(percent),
                None => problems.push(format!(
                    "font.line_height: points or a percentage like \"10%\", not {text:?}"
                )),
            }
        }
        None => {}
    }
    if let Some(theme) = settings.theme {
        config.theme = theme_choice(theme);
    }
    crate::theme::apply_overrides(&settings.colors, &mut config.overrides, problems);
    if let Some(background) = window.background {
        (config.blur, config.glass) = match background {
            Background::Opaque => (false, None),
            Background::Blur => (true, None),
            Background::Glass => (true, Some(Glass::Regular)),
            Background::GlassClear => (true, Some(Glass::Clear)),
        };
    }
    if let Some(style) = cursor.style {
        config.cursor.style = match style {
            CursorShape::Block => CursorStyle::Block,
            CursorShape::Bar => CursorStyle::Bar,
            CursorShape::Underline => CursorStyle::Underline,
        };
    }
    if let Some(blink) = cursor.blink {
        config.cursor.blink = blink;
    }
    let clipboard = settings.clipboard;
    if let Some(copy) = clipboard.copy_on_select {
        config.copy_on_select = if copy {
            CopyOnSelect::Clipboard
        } else {
            CopyOnSelect::Off
        };
    }
    if let Some(write) = clipboard.osc52_write {
        config.clipboard_write = write;
    }
    if let Some(protect) = clipboard.paste_protection {
        config.paste_protection = protect;
    }
    let keymap = settings.keymap;
    if let Some(mode) = keymap.mode {
        config.keymap = match mode {
            KeymapModeSetting::Default => KeymapMode::Default,
            KeymapModeSetting::Prefix => KeymapMode::Prefix,
        };
    }
    if let Some(prefix) = keymap.prefix {
        match Trigger::parse(&prefix) {
            Ok(trigger) => config.prefix = trigger,
            Err(error) => problems.push(format!("keymap.prefix: {error}")),
        }
    }
    if let Some(ms) = keymap.repeat_ms {
        config.prefix_repeat_ms = ms;
    }
}

fn in_range(
    problems: &mut Vec<String>,
    path: &str,
    value: f32,
    low: f32,
    high: f32,
) -> Option<f32> {
    if (low..=high).contains(&value) {
        Some(value)
    } else {
        problems.push(format!("{path}: {value} is out of {low} to {high}"));
        None
    }
}

fn theme_choice(theme: Theme) -> ThemeChoice {
    match theme {
        Theme::Name(name) => ThemeChoice::Single(name),
        Theme::Pair(pair) => {
            let light = pair.light.unwrap_or_else(|| "sh1ft-light".into());
            let dark = pair.dark.unwrap_or_else(|| "sh1ft-dark".into());
            match pair.mode.unwrap_or(ThemeMode::System) {
                ThemeMode::System => ThemeChoice::LightDark { light, dark },
                ThemeMode::Light => ThemeChoice::Single(light),
                ThemeMode::Dark => ThemeChoice::Single(dark),
            }
        }
    }
}
