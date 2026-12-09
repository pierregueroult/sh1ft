//! sh1ft's configuration: `settings.json`, `keymap.json` and `themes/<name>.json` under
//! `~/.config/sh1ft`, JSON with comments. Reading writes nothing; a value sh1ft cannot use becomes
//! a [`Problem`] and keeps its default, never an error.

mod bindings;
mod keys;
mod lenient;
pub mod schema;
mod settings;
mod theme;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub use keys::{ACTIONS, BindAction, KEY_NAMES, Trigger};
pub use theme::{BUILT_IN, default_theme, parse_color};

/// What "Open Config File" creates.
pub const STARTER_SETTINGS: &str = r#"{
  "$schema": "./schemas/settings.json"
  // Every key is optional: your editor lists them from the schema.
  // Example: "font": { "family": "JetBrains Mono", "size": 14 }
}
"#;

/// What "Open Keymap File" creates. A top-level array cannot name its schema: point your editor
/// at ./schemas/keymap.json for completion.
pub const STARTER_KEYMAP: &str = r#"// Schema: ./schemas/keymap.json
// Keys are modifiers and a key joined by "-": cmd-shift-p, ctrl-a, alt-enter.
// An action is a name, ["goto_tab", 3], ["send_text", "ls\n"], or null to remove a default key.
[
  { "context": "Workspace", "bindings": {} },
  { "context": "Prefix", "bindings": {} }
]
"#;

/// Files larger than this are not read.
const MAX_BYTES: u64 = 1 << 20;

/// A regular file's text, up to [`MAX_BYTES`].
pub(crate) fn read_bounded(path: &Path) -> std::io::Result<String> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if meta.len() > MAX_BYTES {
        return Err(std::io::Error::other("larger than 1 MiB"));
    }
    std::fs::read_to_string(path)
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOnSelect {
    Off,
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
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.file {
            Some(file) => write!(f, "{}: {}", file.display(), self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Where the config lives: one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    pub dir: PathBuf,
}

impl Sources {
    /// `$XDG_CONFIG_HOME/sh1ft`, else `~/.config/sh1ft`.
    pub fn for_home(home: &Path, xdg_config: Option<&Path>) -> Sources {
        let xdg = xdg_config.map_or_else(|| home.join(".config"), Path::to_path_buf);
        Sources {
            dir: xdg.join("sh1ft"),
        }
    }

    pub fn settings(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    pub fn keymap(&self) -> PathBuf {
        self.dir.join("keymap.json")
    }

    pub fn themes(&self) -> PathBuf {
        self.dir.join("themes")
    }

    pub fn schemas(&self) -> PathBuf {
        self.dir.join("schemas")
    }

    /// The file of the Ghostty-syntax config sh1ft read before.
    pub fn legacy(&self) -> PathBuf {
        self.dir.join("config")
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
    /// macOS 26's Liquid Glass behind the terminals (`window.background`).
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
            prefix: Trigger::parse("ctrl-a").expect("default prefix"),
            prefix_repeat_ms: 500,
            keybinds: Vec::new(),
            prefix_binds: Vec::new(),
            problems: Vec::new(),
            files: Vec::new(),
        }
    }
}

/// Reads `settings.json`, then `keymap.json`. A missing file is no problem.
pub fn load(sources: &Sources) -> Config {
    let mut config = Config::default();
    let mut files = Vec::new();
    let settings_path = sources.settings();
    if let Some(value) = read_json(&settings_path, &mut files, &mut config.problems) {
        let (read, mut messages) = lenient::read::<settings::Settings>(value);
        settings::apply(read, &mut config, &mut messages);
        problems_in(&settings_path, messages, &mut config.problems);
    }
    let keymap_path = sources.keymap();
    if let Some(value) = read_json(&keymap_path, &mut files, &mut config.problems) {
        let mut messages = Vec::new();
        bindings::apply(&value, &mut config, &mut messages);
        problems_in(&keymap_path, messages, &mut config.problems);
    }
    let legacy = sources.legacy();
    let stamp = modified(&legacy);
    if stamp.is_some() {
        config.problems.push(Problem {
            file: Some(legacy.clone()),
            message: "this file is no longer read: sh1ft reads settings.json and keymap.json \
                      next to it"
                .into(),
        });
    }
    files.push((legacy, stamp));
    for name in theme_names(&config.theme) {
        let path = theme::file_of(name, &sources.themes());
        let stamp = modified(&path);
        files.push((path, stamp));
    }
    config.files = files;
    config
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn problems_in(file: &Path, messages: Vec<String>, into: &mut Vec<Problem>) {
    into.extend(messages.into_iter().map(|message| Problem {
        file: Some(file.to_owned()),
        message,
    }));
}

/// The JSON at `path`, noted in `files`; `None` when absent, or unreadable with a problem.
fn read_json(
    path: &Path,
    files: &mut Vec<(PathBuf, Option<SystemTime>)>,
    problems: &mut Vec<Problem>,
) -> Option<serde_json_lenient::Value> {
    let stamp = modified(path);
    files.push((path.to_owned(), stamp));
    stamp?;
    let problem = |message: String| Problem {
        file: Some(path.to_owned()),
        message,
    };
    let text = match read_bounded(path) {
        Ok(text) => text,
        Err(error) => {
            problems.push(problem(format!("cannot read: {error}")));
            return None;
        }
    };
    match lenient::parse(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            problems.push(problem(format!(
                "not valid JSON, nothing in it applies: {error}"
            )));
            None
        }
    }
}

fn theme_names(theme: &ThemeChoice) -> Vec<&str> {
    match theme {
        ThemeChoice::Single(name) => vec![name],
        ThemeChoice::LightDark { light, dark } => vec![light, dark],
    }
}

/// The colors for an appearance: the theme's, then the settings' own on top.
pub fn resolve_theme(config: &Config, dark: bool, themes: &Path) -> (Colors, Vec<Problem>) {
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
    let (theme, problems) = theme::find_or_default(name, dark, themes);
    (theme.layered(&config.overrides), problems)
}

/// True when a file read or looked for has a different modification time now.
pub fn changed(config: &Config) -> bool {
    config
        .files
        .iter()
        .any(|(path, then)| modified(path) != *then)
}
