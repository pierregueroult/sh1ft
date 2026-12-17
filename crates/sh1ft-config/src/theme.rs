//! Themes: `themes/<name>.json` files, then the built-in ones. Terminal colors, and optionally
//! the chrome's in a `ui` block.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;

use crate::settings::{ColorOverrides, ColorText};
use crate::{Colors, Problem, Rgb, Rgba, UiColors, lenient, read_bounded};

/// The themes sh1ft ships, by name.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("sh1ft-dark", include_str!("themes/sh1ft-dark.json")),
    ("sh1ft-light", include_str!("themes/sh1ft-light.json")),
    (
        "catppuccin-latte",
        include_str!("themes/catppuccin-latte.json"),
    ),
    (
        "catppuccin-frappe",
        include_str!("themes/catppuccin-frappe.json"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("themes/catppuccin-macchiato.json"),
    ),
    (
        "catppuccin-mocha",
        include_str!("themes/catppuccin-mocha.json"),
    ),
];

/// A theme file.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeFile {
    /// The schema this file follows, for editors.
    #[serde(rename = "$schema")]
    pub schema: Option<String>,
    /// The name to show. The file name, without `.json`, is the one settings use.
    pub name: Option<String>,
    /// Whether the theme is light or dark.
    pub appearance: Option<Appearance>,
    pub colors: ThemeColors,
    /// The chrome's colors. Each role it lacks is derived from the terminal colors.
    pub ui: Option<ThemeUi>,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Light,
    Dark,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeColors {
    pub background: Option<ColorText>,
    pub foreground: Option<ColorText>,
    pub cursor: Option<ColorText>,
    pub selection_background: Option<ColorText>,
    pub selection_foreground: Option<ColorText>,
    /// The palette from slot 0: 16 colors usually, up to 256.
    pub palette: Vec<ColorText>,
}

/// The chrome's colors, by role.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeUi {
    /// Behind the sidebar and around the cards.
    pub window: Option<ColorText>,
    /// Pane cards; the terminal background usually.
    pub card: Option<ColorText>,
    /// The selected row, the top bar's task pill.
    pub raised: Option<ColorText>,
    /// Chips and key caps.
    pub chip: Option<ColorText>,
    /// Borders and dividers.
    pub hairline: Option<ColorText>,
    /// The pane bar's bottom border.
    pub divider: Option<ColorText>,
    /// Body text.
    pub text: Option<ColorText>,
    /// Secondary text.
    pub muted: Option<ColorText>,
    /// Grips, disabled items.
    pub faint: Option<ColorText>,
    /// Focus ring, primary button, links.
    pub accent: Option<ColorText>,
    /// An agent that needs you.
    pub attention: Option<ColorText>,
    /// Done, added lines.
    pub success: Option<ColorText>,
    /// Failed, removed lines.
    pub danger: Option<ColorText>,
    /// The Claude Code logo.
    pub warm: Option<ColorText>,
    /// An added line's background.
    pub added_bg: Option<ColorText>,
    /// A removed line's background.
    pub removed_bg: Option<ColorText>,
    /// The card shadow, with alpha.
    pub shadow: Option<AlphaColorText>,
    /// The colors projects pick from.
    pub projects: Vec<ColorText>,
}

/// A color that may carry alpha, `#rrggbbaa`, `#rrggbb` or `#rgb`.
#[derive(Debug, Clone, Deserialize)]
pub struct AlphaColorText(pub String);

impl JsonSchema for AlphaColorText {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "AlphaColor".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A color, #rrggbbaa, #rrggbb or #rgb.",
            "type": "string",
            "pattern": "^#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$"
        })
    }
}

/// `#rrggbbaa`; else as [`parse_color`], opaque.
pub fn parse_color_alpha(text: &str) -> Result<Rgba, String> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() == 8 && hex.is_ascii() {
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16);
        return match (byte(0), byte(2), byte(4), byte(6)) {
            (Ok(r), Ok(g), Ok(b), Ok(a)) => Ok(Rgba { r, g, b, a }),
            _ => Err(format!("not a color: {text:?}")),
        };
    }
    parse_color(text).map(|Rgb(r, g, b)| Rgba { r, g, b, a: 255 })
}

/// `#rrggbb`, `rrggbb`, `#rgb`.
pub fn parse_color(text: &str) -> Result<Rgb, String> {
    let hex = text.trim().trim_start_matches('#');
    let digits: Vec<u8> = hex
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("not a color: {text:?}"))?;
    match digits.as_slice() {
        [r, g, b] => Ok(Rgb(r * 17, g * 17, b * 17)),
        [r1, r2, g1, g2, b1, b2] => Ok(Rgb(r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2)),
        _ => Err(format!("not a color: {text:?}")),
    }
}

/// Sets `slot` from `text`, or tells why not.
fn set(slot: &mut Option<Rgb>, text: Option<&ColorText>, path: &str, problems: &mut Vec<String>) {
    if let Some(ColorText(text)) = text {
        match parse_color(text) {
            Ok(color) => *slot = Some(color),
            Err(error) => problems.push(format!("{path}: {error}")),
        }
    }
}

/// A theme file's `ui` block; each bad color is a problem and the rest applies.
fn ui_of(from: &ThemeUi, problems: &mut Vec<String>) -> UiColors {
    let mut ui = UiColors::default();
    let roles = [
        (&mut ui.window, &from.window, "window"),
        (&mut ui.card, &from.card, "card"),
        (&mut ui.raised, &from.raised, "raised"),
        (&mut ui.chip, &from.chip, "chip"),
        (&mut ui.hairline, &from.hairline, "hairline"),
        (&mut ui.divider, &from.divider, "divider"),
        (&mut ui.text, &from.text, "text"),
        (&mut ui.muted, &from.muted, "muted"),
        (&mut ui.faint, &from.faint, "faint"),
        (&mut ui.accent, &from.accent, "accent"),
        (&mut ui.attention, &from.attention, "attention"),
        (&mut ui.success, &from.success, "success"),
        (&mut ui.danger, &from.danger, "danger"),
        (&mut ui.warm, &from.warm, "warm"),
        (&mut ui.added_bg, &from.added_bg, "added_bg"),
        (&mut ui.removed_bg, &from.removed_bg, "removed_bg"),
    ];
    for (slot, text, role) in roles {
        set(slot, text.as_ref(), &format!("ui.{role}"), problems);
    }
    if let Some(AlphaColorText(text)) = &from.shadow {
        match parse_color_alpha(text) {
            Ok(color) => ui.shadow = Some(color),
            Err(error) => problems.push(format!("ui.shadow: {error}")),
        }
    }
    for (index, ColorText(text)) in from.projects.iter().enumerate() {
        match parse_color(text) {
            Ok(color) => ui.projects.push(color),
            Err(error) => problems.push(format!("ui.projects.{index}: {error}")),
        }
    }
    ui
}

/// The five named colors, the same in settings and theme files.
struct Named<'a> {
    background: Option<&'a ColorText>,
    foreground: Option<&'a ColorText>,
    cursor: Option<&'a ColorText>,
    selection_background: Option<&'a ColorText>,
    selection_foreground: Option<&'a ColorText>,
}

impl Named<'_> {
    fn apply(&self, into: &mut Colors, problems: &mut Vec<String>) {
        set(
            &mut into.background,
            self.background,
            "colors.background",
            problems,
        );
        set(
            &mut into.foreground,
            self.foreground,
            "colors.foreground",
            problems,
        );
        set(&mut into.cursor, self.cursor, "colors.cursor", problems);
        set(
            &mut into.selection_background,
            self.selection_background,
            "colors.selection_background",
            problems,
        );
        set(
            &mut into.selection_foreground,
            self.selection_foreground,
            "colors.selection_foreground",
            problems,
        );
    }
}

/// The settings' `colors` into `overrides`; the palette by index.
pub(crate) fn apply_overrides(
    from: &ColorOverrides,
    overrides: &mut Colors,
    problems: &mut Vec<String>,
) {
    Named {
        background: from.background.as_ref(),
        foreground: from.foreground.as_ref(),
        cursor: from.cursor.as_ref(),
        selection_background: from.selection_background.as_ref(),
        selection_foreground: from.selection_foreground.as_ref(),
    }
    .apply(overrides, problems);
    for (index, color) in &from.palette {
        let path = format!("colors.palette.{index}");
        match index.parse::<u8>() {
            Ok(slot) => set(
                &mut overrides.palette[usize::from(slot)],
                Some(color),
                &path,
                problems,
            ),
            Err(_) => problems.push(format!("{path}: a palette index is 0 to 255")),
        }
    }
}

/// A theme file's colors, and what in it could not be used.
fn colors_of(text: &str) -> Result<(Colors, Vec<String>), String> {
    let (file, mut problems) = lenient::read::<ThemeFile>(lenient::parse(text)?);
    let mut colors = Colors::default();
    let c = &file.colors;
    Named {
        background: c.background.as_ref(),
        foreground: c.foreground.as_ref(),
        cursor: c.cursor.as_ref(),
        selection_background: c.selection_background.as_ref(),
        selection_foreground: c.selection_foreground.as_ref(),
    }
    .apply(&mut colors, &mut problems);
    if c.palette.len() > 256 {
        problems.push("colors.palette: 256 colors at most".into());
    }
    for (slot, color) in c.palette.iter().take(256).enumerate() {
        let path = format!("colors.palette.{slot}");
        set(&mut colors.palette[slot], Some(color), &path, &mut problems);
    }
    if let Some(ui) = &file.ui {
        colors.ui = ui_of(ui, &mut problems);
    }
    Ok((colors, problems))
}

/// The file a theme name reads in `dir`.
pub(crate) fn file_of(name: &str, dir: &Path) -> PathBuf {
    dir.join(format!(
        "{}.json",
        name.strip_suffix(".json").unwrap_or(name)
    ))
}

fn built_in(name: &str) -> Option<Colors> {
    let name = name.strip_suffix(".json").unwrap_or(name);
    BUILT_IN
        .iter()
        .find(|(builtin, _)| *builtin == name)
        .and_then(|(_, text)| colors_of(text).ok())
        .map(|(colors, _)| colors)
}

/// The built-in default for an appearance.
pub fn default_theme(dark: bool) -> Colors {
    built_in(if dark { "sh1ft-dark" } else { "sh1ft-light" }).expect("built-in theme")
}

/// The theme named `name` from `dir`, then the built-in ones; else the default for that
/// appearance. A file's problems come back with it; a terminal color it lacks or got wrong is
/// the default theme's. Its `ui` block is its own alone: a role it lacks stays derived.
pub fn find_or_default(name: &str, dark: bool, dir: &Path) -> (Colors, Vec<Problem>) {
    let path = file_of(name, dir);
    let problem = |message: String| Problem {
        file: Some(path.clone()),
        message,
    };
    match read_bounded(&path) {
        Ok(text) => match colors_of(&text) {
            Ok((colors, problems)) => {
                let mut theme = default_theme(dark).layered(&colors);
                theme.ui = colors.ui;
                (theme, problems.into_iter().map(problem).collect())
            }
            Err(error) => (
                default_theme(dark),
                vec![problem(format!("theme {name:?} is not JSON: {error}"))],
            ),
        },
        Err(_) => match built_in(name) {
            Some(colors) => (colors, Vec::new()),
            None => (
                default_theme(dark),
                vec![Problem {
                    file: None,
                    message: format!("theme not found: {name}"),
                }],
            ),
        },
    }
}
