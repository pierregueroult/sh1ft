//! sh1ft's configuration: Ghostty's config files, then sh1ft's own, in Ghostty's syntax. Nothing
//! here writes a file; a value sh1ft cannot use becomes a [`Problem`], never an error.

mod keys;
mod parse;
mod theme;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub use keys::{ACTIONS, BindAction, Trigger, unescape};
pub use theme::{BUILT_IN, default_theme, parse_color};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Colors a theme or the config sets; `None` leaves the layer below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colors {
    pub background: Option<Rgb>,
    pub foreground: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub selection_background: Option<Rgb>,
    pub selection_foreground: Option<Rgb>,
    pub palette: [Option<Rgb>; 256],
}

impl Default for Colors {
    fn default() -> Colors {
        Colors {
            background: None,
            foreground: None,
            cursor: None,
            selection_background: None,
            selection_foreground: None,
            palette: [None; 256],
        }
    }
}

impl Colors {
    /// `over`'s colors where it sets them, else this one's.
    pub fn layered(&self, over: &Colors) -> Colors {
        let mut palette = self.palette;
        for (slot, color) in palette.iter_mut().zip(over.palette) {
            if color.is_some() {
                *slot = color;
            }
        }
        Colors {
            background: over.background.or(self.background),
            foreground: over.foreground.or(self.foreground),
            cursor: over.cursor.or(self.cursor),
            selection_background: over.selection_background.or(self.selection_background),
            selection_foreground: over.selection_foreground.or(self.selection_foreground),
            palette,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CellAdjust {
    Points(f32),
    Percent(f32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeChoice {
    Single(String),
    LightDark { light: String, dark: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CursorConfig {
    pub style: CursorStyle,
    pub blink: bool,
    pub opacity: f32,
}

/// Ghostty's `true` means its primary selection, which macOS has not: both copy to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOnSelect {
    Off,
    Primary,
    Clipboard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapMode {
    Default,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub message: String,
}

impl Problem {
    fn at(file: &Path, line: usize, message: String) -> Problem {
        Problem {
            file: Some(file.to_owned()),
            line: Some(line),
            message,
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => write!(f, "{}:{line}: {}", file.display(), self.message),
            (Some(file), None) => write!(f, "{}: {}", file.display(), self.message),
            _ => f.write_str(&self.message),
        }
    }
}

/// Where the config is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// Ghostty's files, in reading order.
    pub ghostty: Vec<PathBuf>,
    /// sh1ft's own file, read last.
    pub sh1ft: PathBuf,
    /// Theme folders, searched in order before the built-in themes.
    pub theme_dirs: Vec<PathBuf>,
}

impl Sources {
    /// Ghostty's XDG files (`config` then `config.ghostty`), then its macOS ones; sh1ft's file
    /// under the same XDG folder.
    pub fn for_home(home: &Path, xdg_config: Option<&Path>) -> Sources {
        let xdg = xdg_config.map_or_else(|| home.join(".config"), Path::to_path_buf);
        let mac = home.join("Library/Application Support/com.mitchellh.ghostty");
        Sources {
            ghostty: vec![
                xdg.join("ghostty/config"),
                xdg.join("ghostty/config.ghostty"),
                mac.join("config"),
                mac.join("config.ghostty"),
            ],
            sh1ft: xdg.join("sh1ft/config"),
            theme_dirs: vec![
                xdg.join("sh1ft/themes"),
                xdg.join("ghostty/themes"),
                PathBuf::from("/Applications/Ghostty.app/Contents/Resources/ghostty/themes"),
            ],
        }
    }
}

/// The two Liquid Glass styles macOS offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glass {
    Regular,
    /// More transparent.
    Clear,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub font_family: Option<String>,
    pub font_size: f32,
    pub cell_height: CellAdjust,
    pub theme: ThemeChoice,
    /// Colors set in the config itself, over the theme.
    pub overrides: Colors,
    pub background_opacity: f32,
    pub blur: bool,
    /// macOS 26's Liquid Glass behind the terminals (`background-blur = macos-glass-*`).
    pub glass: Option<Glass>,
    /// Horizontal and vertical padding around the grid, in points.
    pub padding: (f32, f32),
    pub cursor: CursorConfig,
    pub copy_on_select: CopyOnSelect,
    pub clipboard_write: bool,
    pub paste_protection: bool,
    pub scrollback_lines: usize,
    pub keymap: KeymapMode,
    pub prefix: Trigger,
    pub prefix_repeat_ms: u64,
    pub keybinds: Vec<(Trigger, BindAction)>,
    pub prefix_binds: Vec<(Trigger, BindAction)>,
    pub clear_prefix_defaults: bool,
    pub problems: Vec<Problem>,
    /// Every file read or looked for, with its modification time then.
    pub files: Vec<(PathBuf, Option<SystemTime>)>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            font_family: None,
            font_size: 13.,
            cell_height: CellAdjust::Points(0.),
            theme: ThemeChoice::LightDark {
                light: "sh1ft-light".into(),
                dark: "sh1ft-dark".into(),
            },
            overrides: Colors::default(),
            background_opacity: 1.,
            blur: false,
            glass: None,
            padding: (8., 6.),
            cursor: CursorConfig {
                style: CursorStyle::Block,
                blink: true,
                opacity: 1.,
            },
            copy_on_select: CopyOnSelect::Off,
            clipboard_write: true,
            paste_protection: true,
            scrollback_lines: 10_000,
            keymap: KeymapMode::Default,
            prefix: Trigger::parse("ctrl+a").expect("default prefix"),
            prefix_repeat_ms: 500,
            keybinds: Vec::new(),
            prefix_binds: Vec::new(),
            clear_prefix_defaults: false,
            problems: Vec::new(),
            files: Vec::new(),
        }
    }
}

/// Reads Ghostty's files, then sh1ft's.
pub fn load(sources: &Sources) -> Config {
    let mut config = Config::default();
    let mut files = Vec::new();
    for (path, strict) in sources
        .ghostty
        .iter()
        .map(|p| (p, false))
        .chain([(&sources.sh1ft, true)])
    {
        let (entries, problems) = parse::read_tree(path, &mut files);
        config.problems.extend(problems);
        let mut family_set = false;
        for entry in entries {
            if let Err(message) = apply(&mut config, &entry, strict, &mut family_set) {
                config
                    .problems
                    .push(Problem::at(&entry.file, entry.line, message));
            }
        }
    }
    config.files = files;
    config
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("not a number: {value:?}"))
}

fn boolean(value: &str) -> Result<bool, String> {
    match value {
        "true" | "" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("true or false, not {value:?}")),
    }
}

fn apply(
    config: &mut Config,
    entry: &parse::Entry,
    strict: bool,
    family_set: &mut bool,
) -> Result<(), String> {
    let value = entry.value.as_str();
    let defaults = Config::default();
    match entry.key.as_str() {
        "font-family" => {
            // Repeated lines add fallbacks in Ghostty: the first one of a file is the font.
            if value.is_empty() {
                config.font_family = None;
            } else if !*family_set {
                config.font_family = Some(value.to_owned());
                *family_set = true;
            }
        }
        "font-size" => {
            config.font_size = if value.is_empty() {
                defaults.font_size
            } else {
                match number::<f32>(value)? {
                    size if (4. ..=200.).contains(&size) => size,
                    size => return Err(format!("font-size out of range: {size}")),
                }
            }
        }
        "adjust-cell-height" => {
            config.cell_height = match value.strip_suffix('%') {
                _ if value.is_empty() => defaults.cell_height,
                Some(p) => CellAdjust::Percent(number(p.trim())?),
                None => CellAdjust::Points(number(value)?),
            }
        }
        "theme" => {
            config.theme = if value.is_empty() {
                defaults.theme
            } else {
                parse_theme(value)?
            }
        }
        "background"
        | "foreground"
        | "cursor-color"
        | "selection-background"
        | "selection-foreground"
        | "palette" => {
            theme::apply_color(&mut config.overrides, &entry.key, value)?;
        }
        "background-opacity" => {
            config.background_opacity = number::<f32>(value)?.clamp(0., 1.);
        }
        "background-blur-radius" | "background-blur" => {
            config.glass = match value {
                "macos-glass-regular" => Some(Glass::Regular),
                "macos-glass-clear" => Some(Glass::Clear),
                _ => None,
            };
            config.blur = match value {
                "false" | "0" => false,
                "true" | "" => true,
                v if v.starts_with("macos-glass") => true,
                v => number::<f32>(v)? > 0.,
            }
        }
        "window-padding-x" => config.padding.0 = padding(value)?,
        "window-padding-y" => config.padding.1 = padding(value)?,
        "cursor-style" => {
            config.cursor.style = match value {
                "block" | "block_hollow" | "" => CursorStyle::Block,
                "bar" => CursorStyle::Bar,
                "underline" => CursorStyle::Underline,
                other => return Err(format!("unknown cursor-style {other:?}")),
            }
        }
        "cursor-style-blink" => config.cursor.blink = boolean(value)?,
        "cursor-opacity" => config.cursor.opacity = number::<f32>(value)?.clamp(0., 1.),
        "copy-on-select" => {
            config.copy_on_select = match value {
                "false" => CopyOnSelect::Off,
                "true" | "" => CopyOnSelect::Primary,
                "clipboard" => CopyOnSelect::Clipboard,
                other => return Err(format!("unknown copy-on-select {other:?}")),
            }
        }
        "clipboard-write" => {
            config.clipboard_write = match value {
                "allow" | "" => true,
                // sh1ft has no prompt to ask with.
                "deny" | "ask" => false,
                other => return Err(format!("unknown clipboard-write {other:?}")),
            }
        }
        "clipboard-paste-protection" => config.paste_protection = boolean(value)?,
        "scrollback-limit" => {
            let bytes: u64 = number(value)?;
            config.scrollback_lines = (bytes / 100).clamp(1_000, 100_000) as usize;
        }
        "keybind" => {
            if value == "clear" {
                config.keybinds.clear();
                return Ok(());
            }
            let Some((trigger, action)) = keys::split_binding(value) else {
                return Err(format!("keybind takes trigger=action, got {value:?}"));
            };
            match (Trigger::parse(trigger), BindAction::parse(action, strict)) {
                (Ok(trigger), Ok(action)) => config.keybinds.push((trigger, action)),
                // Ghostty triggers sh1ft cannot read (sequences, `global:`) stay Ghostty's.
                (Err(_), _) if !strict => {}
                (Err(error), _) | (_, Err(error)) => return Err(error),
            }
        }
        "keymap" if strict => {
            config.keymap = match value {
                "default" | "" => KeymapMode::Default,
                "prefix" => KeymapMode::Prefix,
                other => return Err(format!("keymap is default or prefix, not {other:?}")),
            }
        }
        "prefix" if strict => config.prefix = Trigger::parse(value)?,
        "prefix-repeat-ms" if strict => config.prefix_repeat_ms = number(value)?,
        "prefix-bind" if strict => {
            if value == "clear" {
                config.prefix_binds.clear();
                config.clear_prefix_defaults = true;
                return Ok(());
            }
            let (key, action) = keys::split_binding(value)
                .ok_or_else(|| format!("prefix-bind takes key=action, got {value:?}"))?;
            config
                .prefix_binds
                .push((Trigger::parse(key)?, BindAction::parse(action, true)?));
        }
        // Ghostty keys sh1ft does not use, and sh1ft keys in Ghostty's file.
        _ => {}
    }
    Ok(())
}

fn padding(value: &str) -> Result<f32, String> {
    // Ghostty allows `left,right`: sh1ft keeps one value for both sides.
    let first = value.split(',').next().unwrap_or("").trim();
    if first.is_empty() {
        return Ok(0.);
    }
    let points: f32 = number(first)?;
    Ok(points.clamp(0., 200.))
}

fn parse_theme(value: &str) -> Result<ThemeChoice, String> {
    if !value.contains("light:") && !value.contains("dark:") {
        return Ok(ThemeChoice::Single(value.to_owned()));
    }
    let (mut light, mut dark) = (None, None);
    for part in value.split(',') {
        match part.trim().split_once(':') {
            Some(("light", name)) => light = Some(name.trim().to_owned()),
            Some(("dark", name)) => dark = Some(name.trim().to_owned()),
            _ => return Err(format!("theme takes light:a,dark:b, got {value:?}")),
        }
    }
    match (light, dark) {
        (Some(light), Some(dark)) => Ok(ThemeChoice::LightDark { light, dark }),
        _ => Err(format!("theme needs both light: and dark:, got {value:?}")),
    }
}

/// The colors for an appearance: the theme's, then the config's own on top.
pub fn resolve_theme(
    config: &Config,
    dark: bool,
    theme_dirs: &[PathBuf],
) -> (Colors, Vec<Problem>) {
    let name = match &config.theme {
        ThemeChoice::Single(name) => name,
        ThemeChoice::LightDark { light, dark: d } => {
            if dark {
                d
            } else {
                light
            }
        }
    };
    let (theme, problem) = theme::find_or_default(name, dark, theme_dirs);
    (
        theme.layered(&config.overrides),
        problem.into_iter().collect(),
    )
}

/// True when a file read or looked for has a different modification time now.
pub fn changed(config: &Config) -> bool {
    config.files.iter().any(|(path, then)| {
        let now = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        now != *then
    })
}
