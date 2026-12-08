//! Theme files: colors only, looked up in folders, then among the built-in themes.

use std::path::{Path, PathBuf};

use crate::parse::{entries, read_bounded};
use crate::{Colors, Problem, Rgb};

/// The themes sh1ft ships, by name.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("sh1ft-dark", include_str!("themes/sh1ft-dark.conf")),
    ("sh1ft-light", include_str!("themes/sh1ft-light.conf")),
    (
        "catppuccin-latte",
        include_str!("themes/catppuccin-latte.conf"),
    ),
    (
        "catppuccin-frappe",
        include_str!("themes/catppuccin-frappe.conf"),
    ),
    (
        "catppuccin-macchiato",
        include_str!("themes/catppuccin-macchiato.conf"),
    ),
    (
        "catppuccin-mocha",
        include_str!("themes/catppuccin-mocha.conf"),
    ),
];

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

/// Applies one color key to `colors`; `Ok(false)` when the key is not a color key.
pub fn apply_color(colors: &mut Colors, key: &str, value: &str) -> Result<bool, String> {
    let slot = match key {
        "background" => &mut colors.background,
        "foreground" => &mut colors.foreground,
        "cursor-color" => &mut colors.cursor,
        "selection-background" => &mut colors.selection_background,
        "selection-foreground" => &mut colors.selection_foreground,
        "palette" => {
            let (index, color) = value
                .split_once('=')
                .ok_or_else(|| format!("palette takes N=#rrggbb, got {value:?}"))?;
            let index: u8 = index
                .trim()
                .parse()
                .map_err(|_| format!("palette index 0 to 255, got {index:?}"))?;
            colors.palette[usize::from(index)] = Some(parse_color(color)?);
            return Ok(true);
        }
        _ => return Ok(false),
    };
    *slot = if value.is_empty() {
        None
    } else {
        Some(parse_color(value)?)
    };
    Ok(true)
}

/// A theme file's colors; other keys and bad lines are ignored.
pub fn colors_of(text: &str) -> Colors {
    let mut colors = Colors::default();
    for entry in entries(text, Path::new("theme")).0 {
        let _ = apply_color(&mut colors, &entry.key, &entry.value);
    }
    colors
}

/// The names tried for `name`: as written, then with `.conf` added or removed.
fn candidates(name: &str) -> Vec<String> {
    let mut names = vec![name.to_owned()];
    match name.strip_suffix(".conf") {
        Some(bare) => names.push(bare.to_owned()),
        None => names.push(format!("{name}.conf")),
    }
    names
}

/// The theme named `name`: a path when it holds a `/`, else from the folders in order, then the
/// built-in ones.
pub fn find(name: &str, dirs: &[PathBuf]) -> Option<Colors> {
    if name.contains('/') {
        return read_bounded(Path::new(name)).ok().map(|t| colors_of(&t));
    }
    let names = candidates(name);
    for dir in dirs {
        for candidate in &names {
            if let Ok(text) = read_bounded(&dir.join(candidate)) {
                return Some(colors_of(&text));
            }
        }
    }
    names.iter().find_map(|candidate| {
        BUILT_IN
            .iter()
            .find(|(builtin, _)| builtin == candidate)
            .map(|(_, text)| colors_of(text))
    })
}

/// The built-in default for an appearance.
pub fn default_theme(dark: bool) -> Colors {
    let name = if dark { "sh1ft-dark" } else { "sh1ft-light" };
    find(name, &[]).expect("built-in theme")
}

/// `find`, or the default for that appearance with a problem.
pub fn find_or_default(name: &str, dark: bool, dirs: &[PathBuf]) -> (Colors, Option<Problem>) {
    match find(name, dirs) {
        Some(colors) => (colors, None),
        None => (
            default_theme(dark),
            Some(Problem {
                file: None,
                line: None,
                message: format!("theme not found: {name}"),
            }),
        ),
    }
}
