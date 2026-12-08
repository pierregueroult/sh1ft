//! The config in force and the terminal appearance it gives, as GPUI globals. Reloaded on
//! `ReloadConfig` and when the window comes back to the front with a file changed.

use gpui::{App, Global, WindowAppearance, WindowBackgroundAppearance, actions};
use sh1ft_config::{CellAdjust, Colors, Config, CursorStyle, Problem, Sources, resolve_theme};
use sh1ft_term::{Appearance, CursorShape, Rgb};

actions!(sh1ft, [ReloadConfig]);

/// The config read last, where it came from, and the system appearance it was resolved for.
pub struct ConfigState {
    pub config: Config,
    pub sources: Sources,
    pub dark: bool,
    /// The config's problems and the theme's.
    pub problems: Vec<Problem>,
}

impl Global for ConfigState {}

/// Ghostty's line height: the font size and a third, rounded, then `adjust-cell-height`.
pub fn line_height_for(font_size: f32, adjust: CellAdjust) -> f32 {
    let base = (font_size * 1.3).round();
    let height = match adjust {
        CellAdjust::Points(points) => base + points,
        CellAdjust::Percent(percent) => (base * (1. + percent / 100.)).round(),
    };
    height.max(font_size.ceil())
}

fn rgb(c: sh1ft_config::Rgb) -> Rgb {
    Rgb {
        r: c.0,
        g: c.1,
        b: c.2,
    }
}

/// The terminal appearance a config and its resolved colors give.
pub fn appearance_from(config: &Config, colors: &Colors) -> Appearance {
    let defaults = Appearance::default();
    let mut palette = sh1ft_term::xterm_palette();
    for (slot, color) in palette.iter_mut().zip(colors.palette) {
        if let Some(color) = color {
            *slot = rgb(color);
        }
    }
    let background = colors.background.map_or(defaults.background, rgb);
    let foreground = colors.foreground.map_or(defaults.foreground, rgb);
    Appearance {
        font_family: config
            .font_family
            .clone()
            .map_or(defaults.font_family, Into::into),
        font_size: config.font_size,
        line_height: line_height_for(config.font_size, config.cell_height),
        padding: config.padding,
        background,
        foreground,
        cursor: colors.cursor.map(rgb),
        selection_bg: colors
            .selection_background
            .map_or(defaults.selection_bg, rgb),
        selection_fg: colors.selection_foreground.map(rgb),
        palette,
        cursor_style: match config.cursor.style {
            CursorStyle::Block => CursorShape::Block,
            CursorStyle::Bar => CursorShape::Bar,
            CursorStyle::Underline => CursorShape::Underline,
        },
        cursor_blink: config.cursor.blink,
        cursor_opacity: config.cursor.opacity,
        background_opacity: config.background_opacity,
    }
}

/// The installed family `wanted` names, as Ghostty finds it: exact, else ignoring case, spaces,
/// dashes and underscores (`JetBrainsMonoNerdFont` is `JetBrainsMono Nerd Font`).
pub fn match_family(wanted: &str, installed: &[String]) -> Option<String> {
    let key = |name: &str| -> String {
        name.chars()
            .filter(|c| !matches!(c, ' ' | '-' | '_'))
            .flat_map(char::to_lowercase)
            .collect()
    };
    if let Some(exact) = installed.iter().find(|name| *name == wanted) {
        return Some(exact.clone());
    }
    let wanted = key(wanted);
    installed.iter().find(|name| key(name) == wanted).cloned()
}

/// Resolves the theme for `dark` and the font family, and sets both globals.
pub fn install(cx: &mut App, config: Config, sources: Sources, dark: bool) {
    let (colors, theme_problems) = resolve_theme(&config, dark, &sources.theme_dirs);
    let mut problems = config.problems.clone();
    problems.extend(theme_problems);
    let mut appearance = appearance_from(&config, &colors);
    if let Some(wanted) = &config.font_family {
        match match_family(wanted, &cx.text_system().all_font_names()) {
            Some(family) => appearance.font_family = family.into(),
            None => {
                appearance.font_family = Appearance::default().font_family;
                problems.push(Problem {
                    file: None,
                    line: None,
                    message: format!("font not installed: {wanted}"),
                });
            }
        }
    }
    cx.set_global(appearance);
    crate::keymap::install(cx, &config);
    cx.set_global(ConfigState {
        config,
        sources,
        dark,
        problems,
    });
}

/// Reads the files again: always when `force`, else only when one changed.
pub fn reload(cx: &mut App, force: bool) {
    let Some(state) = cx.try_global::<ConfigState>() else {
        return;
    };
    if !force && !sh1ft_config::changed(&state.config) {
        return;
    }
    let (sources, dark) = (state.sources.clone(), state.dark);
    let config = sh1ft_config::load(&sources);
    install(cx, config, sources, dark);
}

/// Resolves the theme again for a new system appearance.
pub fn set_dark(cx: &mut App, dark: bool) {
    let Some(state) = cx.try_global::<ConfigState>() else {
        return;
    };
    if state.dark == dark {
        return;
    }
    let (config, sources) = (state.config.clone(), state.sources.clone());
    install(cx, config, sources, dark);
}

/// A translucent window when the config asks for one, blurred behind when it says so.
pub fn window_background(config: &Config) -> WindowBackgroundAppearance {
    match (config.background_opacity < 1., config.blur) {
        (false, _) => WindowBackgroundAppearance::Opaque,
        (true, true) => WindowBackgroundAppearance::Blurred,
        (true, false) => WindowBackgroundAppearance::Transparent,
    }
}

pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Registers `ReloadConfig`.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &ReloadConfig, cx| reload(cx, true));
}
