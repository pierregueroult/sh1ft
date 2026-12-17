//! The config in force and the terminal appearance it gives, as GPUI globals. Reloaded on
//! `ReloadConfig` and when the window comes back to the front with a file changed.

use std::cell::Cell;

use gpui::{App, Global, WindowAppearance, WindowBackgroundAppearance, actions};
use serde::{Deserialize, Serialize};
use sh1ft_config::{
    CellAdjust, Colors, Config, CursorStyle, Problem, Sources, ThemeChoice, UiColors, resolve_theme,
};
use sh1ft_term::{Appearance, CursorShape, Rgb};

actions!(sh1ft, [ReloadConfig]);

/// The side of the theme pair picked from the palette, kept in `ui.json`: `System` follows
/// macOS, `Light` and `Dark` hold that side whatever macOS says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub const ALL: [AppearanceMode; 3] = [
        AppearanceMode::System,
        AppearanceMode::Light,
        AppearanceMode::Dark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AppearanceMode::System => "Appearance: System",
            AppearanceMode::Light => "Appearance: Light",
            AppearanceMode::Dark => "Appearance: Dark",
        }
    }
}

/// The palette's appearance in force, read by every theme resolution.
#[derive(Debug, Clone, Copy, Default)]
struct AppearanceOverride(AppearanceMode);

impl Global for AppearanceOverride {}

/// Dark or light for a mode, macOS being dark or not.
pub fn effective_dark(mode: AppearanceMode, system_dark: bool) -> bool {
    match mode {
        AppearanceMode::System => system_dark,
        AppearanceMode::Light => false,
        AppearanceMode::Dark => true,
    }
}

/// The side a theme is resolved for: the mode only picks a side of a light/dark pair. A single
/// theme (a name, or a pair `theme.mode` already forces) keeps following macOS for the colors
/// it lacks, as before.
pub fn resolved_dark(theme: &ThemeChoice, mode: AppearanceMode, system_dark: bool) -> bool {
    match theme {
        ThemeChoice::LightDark { .. } => effective_dark(mode, system_dark),
        ThemeChoice::Single(_) => system_dark,
    }
}

/// The palette's appearance in force.
pub fn mode(cx: &App) -> AppearanceMode {
    cx.try_global::<AppearanceOverride>()
        .map_or_else(AppearanceMode::default, |o| o.0)
}

/// Stores the palette's appearance and resolves the theme again when it changes the side.
/// Before the config is installed it is only stored, for the first resolution.
pub fn set_mode(cx: &mut App, mode: AppearanceMode) {
    let before = side_in_force(cx);
    cx.set_global(AppearanceOverride(mode));
    let Some(state) = cx.try_global::<ConfigState>() else {
        return;
    };
    if before == Some(state.side_for(mode)) {
        return;
    }
    let (config, sources, dark) = (state.config.clone(), state.sources.clone(), state.dark());
    install(cx, config, sources, dark);
}

/// The theme's `ui` block in force, beside the `Appearance` global: the chrome roles it names.
#[derive(Debug, Clone, Default)]
pub struct UiTheme(pub UiColors);

impl Global for UiTheme {}

/// The config read last, where it came from, and the system appearance it was resolved for.
pub struct ConfigState {
    pub config: Config,
    pub sources: Sources,
    /// macOS is dark; the side in force also depends on the palette's mode (`side_in_force`),
    /// which only the `AppearanceOverride` global holds. A cell so a macOS change that leaves
    /// the side alone is recorded without notifying the global's observers (GPUI notifies on
    /// every `global_mut`).
    pub dark: Cell<bool>,
    /// The config's problems and the theme's.
    pub problems: Vec<Problem>,
}

impl Global for ConfigState {}

impl ConfigState {
    /// macOS is dark.
    pub fn dark(&self) -> bool {
        self.dark.get()
    }

    /// The side this config resolves to under `mode`, for macOS as it is now.
    pub fn side_for(&self, mode: AppearanceMode) -> bool {
        resolved_dark(&self.config.theme, mode, self.dark())
    }
}

/// The side in force (dark or not), `None` before the config is installed. Every change of the
/// mode or of macOS goes through `set_mode` or `set_dark`, which reinstall when it changes, so
/// this is the side the theme was resolved for.
pub fn side_in_force(cx: &App) -> Option<bool> {
    let mode = mode(cx);
    cx.try_global::<ConfigState>()
        .map(|state| state.side_for(mode))
}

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

/// Where the config lives for this user: `$XDG_CONFIG_HOME/sh1ft`, else `~/.config/sh1ft`.
pub fn sources_from_env() -> Sources {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from);
    Sources::for_home(&home, xdg.as_deref())
}

/// Resolves the theme for macOS being `dark` under the palette's mode, and the font family, and
/// sets both globals.
pub fn install(cx: &mut App, config: Config, sources: Sources, dark: bool) {
    let mode = mode(cx);
    let side = resolved_dark(&config.theme, mode, dark);
    let (colors, theme_problems) = resolve_theme(&config, side, &sources.themes());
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
                    message: format!("font not installed: {wanted}"),
                });
            }
        }
    }
    cx.set_global(UiTheme(colors.ui));
    cx.set_global(appearance);
    crate::keymap::install(cx, &config);
    cx.set_global(ConfigState {
        config,
        sources,
        dark: Cell::new(dark),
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
    let (sources, dark) = (state.sources.clone(), state.dark());
    let config = sh1ft_config::load(&sources);
    install(cx, config, sources, dark);
}

/// Records a new system appearance; resolves the theme again only when the side in force
/// changes (a mode forced from the palette ignores macOS).
pub fn set_dark(cx: &mut App, dark: bool) {
    let Some(state) = cx.try_global::<ConfigState>() else {
        return;
    };
    if state.dark() == dark {
        return;
    }
    let mode = mode(cx);
    let before = state.side_for(mode);
    state.dark.set(dark);
    if state.side_for(mode) == before {
        return;
    }
    let (config, sources) = (state.config.clone(), state.sources.clone());
    install(cx, config, sources, dark);
}

/// The window behind the terminals: always opaque, whatever the config.
pub fn window_background(_config: &Config) -> WindowBackgroundAppearance {
    WindowBackgroundAppearance::Opaque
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

#[cfg(test)]
mod tests {
    use sh1ft_config::ThemeChoice;

    use super::*;

    #[test]
    fn effective_dark_follows_the_override() {
        assert!(effective_dark(AppearanceMode::System, true));
        assert!(!effective_dark(AppearanceMode::System, false));
        assert!(!effective_dark(AppearanceMode::Light, true));
        assert!(effective_dark(AppearanceMode::Dark, false));
    }

    #[test]
    fn the_override_only_picks_a_side_of_a_pair() {
        let pair = ThemeChoice::LightDark {
            light: "sh1ft-light".into(),
            dark: "sh1ft-dark".into(),
        };
        let single = ThemeChoice::Single("sh1ft-light".into());
        assert!(resolved_dark(&pair, AppearanceMode::Dark, false));
        assert!(!resolved_dark(&pair, AppearanceMode::Light, true));
        assert!(resolved_dark(&pair, AppearanceMode::System, true));
        assert!(resolved_dark(&single, AppearanceMode::Light, true));
        assert!(!resolved_dark(&single, AppearanceMode::Dark, false));
    }

    /// The side in force and the terminal background it gives.
    fn side(cx: &gpui::App) -> (bool, Rgb) {
        (
            side_in_force(cx).unwrap(),
            cx.global::<Appearance>().background,
        )
    }

    #[gpui::test]
    fn a_forced_mode_wins_over_macos_until_system(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            let sources = Sources::for_home(dir.path(), None);
            install(cx, Config::default(), sources, false);
            let light = side(cx);
            assert!(!light.0);
            set_mode(cx, AppearanceMode::Dark);
            let dark = side(cx);
            assert!(dark.0);
            assert_ne!(dark.1, light.1, "the dark theme's background");
            set_dark(cx, true);
            set_dark(cx, false);
            assert_eq!(side(cx), dark, "macOS ignored while forced");
            set_mode(cx, AppearanceMode::System);
            assert_eq!(side(cx), light, "back to macOS, which is light");
            set_dark(cx, true);
            assert_eq!(side(cx), dark);
            set_mode(cx, AppearanceMode::Light);
            assert_eq!(side(cx), light);
        });
    }

    #[gpui::test]
    fn a_macos_flip_under_a_forced_mode_reinstalls_nothing(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            install(
                cx,
                Config::default(),
                Sources::for_home(dir.path(), None),
                false,
            );
            set_mode(cx, AppearanceMode::Dark);
        });
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = notified.clone();
        cx.update(|cx| {
            cx.observe_global::<ConfigState>(move |_| count.set(count.get() + 1))
                .detach();
        });
        let before = cx.update(|cx| side(cx));
        cx.update(|cx| set_dark(cx, true));
        cx.run_until_parked();
        assert_eq!(notified.get(), 0, "the side did not change");
        assert_eq!(cx.update(|cx| side(cx)), before);
        assert!(
            cx.update(|cx| cx.global::<ConfigState>().dark()),
            "macOS tracked"
        );
        cx.update(|cx| set_dark(cx, false));
        cx.update(|cx| set_mode(cx, AppearanceMode::System));
        cx.run_until_parked();
        assert!(
            !cx.update(|cx| side(cx)).0,
            "System picks macOS as it is now"
        );
        assert_eq!(notified.get(), 1, "only the mode change reinstalled");
    }

    /// System picked while it gives the side already shown, then macOS flips: the theme follows.
    #[gpui::test]
    fn system_picked_on_the_same_side_follows_macos_after(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            install(
                cx,
                Config::default(),
                Sources::for_home(dir.path(), None),
                false,
            );
            let light = side(cx);
            set_mode(cx, AppearanceMode::Dark);
            let dark = side(cx);
            set_dark(cx, true);
            set_mode(cx, AppearanceMode::System);
            assert_eq!(side(cx), dark);
            set_dark(cx, false);
            assert_eq!(side(cx), light, "System follows macOS back to light");
        });
    }

    #[gpui::test]
    fn install_sets_the_theme_ui_beside_the_appearance(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            install(
                cx,
                Config::default(),
                Sources::for_home(dir.path(), None),
                true,
            );
            let ui = &cx.global::<UiTheme>().0;
            assert_eq!(ui.window, Some(sh1ft_config::Rgb(0x17, 0x16, 0x1d)));
            assert_eq!(
                crate::theme::current(cx).window,
                crate::theme::hsla(Rgb {
                    r: 0x17,
                    g: 0x16,
                    b: 0x1d
                })
            );
        });
    }

    #[test]
    fn an_older_file_reads_as_system() {
        assert_eq!(AppearanceMode::default(), AppearanceMode::System);
        let mode: AppearanceMode = serde_json::from_str("\"dark\"").unwrap();
        assert_eq!(mode, AppearanceMode::Dark);
        assert_eq!(
            serde_json::to_string(&AppearanceMode::Light).unwrap(),
            "\"light\""
        );
    }

    #[test]
    fn the_window_is_always_opaque() {
        assert_eq!(
            window_background(&Config::default()),
            WindowBackgroundAppearance::Opaque
        );
    }
}
