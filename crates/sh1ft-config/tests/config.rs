//! Reading the JSON config, its keymap and themes.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use sh1ft_config::{
    BindAction, CellAdjust, CopyOnSelect, CursorStyle, KeymapMode, Rgb, Rgba, Sources, ThemeChoice,
    Trigger, UiColors, changed, default_theme, load, parse_color_alpha, resolve_theme, schema,
};

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        Home {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn sources(&self) -> Sources {
        Sources::for_home(self.dir.path(), None)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(".config/sh1ft").join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn load(&self) -> sh1ft_config::Config {
        load(&self.sources())
    }
}

fn messages(config: &sh1ft_config::Config) -> Vec<String> {
    config.problems.iter().map(|p| p.message.clone()).collect()
}

/// The spec's `settings.json` example.
const SETTINGS: &str = r##"{
  "$schema": "./schemas/settings.json",
  // the font
  "font": { "family": "JetBrains Mono", "size": 14, "line_height": "10%" },
  "theme": { "mode": "system", "light": "catppuccin-latte", "dark": "catppuccin-mocha" },
  "colors": { "background": "#1e1e2e", "palette": { "1": "#ff0000" } },
  "window": { "padding": [10, 4] },
  "cursor": { "style": "bar", "blink": false, "opacity": 0.5 },
  "clipboard": { "copy_on_select": true, "osc52_write": false, "paste_protection": false },
  "scrollback_lines": 20000,
  "keymap": { "mode": "prefix", "prefix": "ctrl-b", "repeat_ms": 300 },
}"##;

#[test]
fn no_files_give_the_defaults() {
    let config = Home::new().load();
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.keymap, KeymapMode::Default);
}

#[test]
fn settings_apply_over_defaults() {
    let home = Home::new();
    home.write("settings.json", SETTINGS);
    let config = home.load();
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert_eq!(config.font_family.as_deref(), Some("JetBrains Mono"));
    assert_eq!(config.font_size, 14.);
    assert_eq!(config.cell_height, CellAdjust::Percent(10.));
    assert_eq!(
        config.theme,
        ThemeChoice::LightDark {
            light: "catppuccin-latte".into(),
            dark: "catppuccin-mocha".into()
        }
    );
    assert_eq!(config.overrides.background, Some(Rgb(0x1e, 0x1e, 0x2e)));
    assert_eq!(config.overrides.palette[1], Some(Rgb(0xff, 0, 0)));
    assert_eq!(config.padding, (10., 4.));
    assert_eq!(config.cursor.style, CursorStyle::Bar);
    assert!(!config.cursor.blink);
    assert_eq!(config.cursor.opacity, 0.5);
    assert_eq!(config.copy_on_select, CopyOnSelect::Clipboard);
    assert!(!config.clipboard_write);
    assert!(!config.paste_protection);
    assert_eq!(config.scrollback_lines, 20_000);
    assert_eq!(config.keymap, KeymapMode::Prefix);
    assert_eq!(config.prefix, Trigger::parse("ctrl-b").unwrap());
    assert_eq!(config.prefix_repeat_ms, 300);
}

#[test]
fn old_window_keys_are_reported_and_ignored() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{ "window": { "opacity": 0.75, "background": "glass", "padding": [10, 8] },
             "font": { "size": 15 } }"#,
    );
    let config = home.load();
    assert_eq!(config.padding, (10., 8.));
    assert_eq!(config.font_size, 15.);
    let messages = messages(&config);
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("window.opacity is no longer supported"))
    );
    assert!(
        messages
            .iter()
            .any(|m| m.starts_with("window.background is no longer supported"))
    );
    assert_eq!(messages.len(), 2, "{messages:?}");
}

#[test]
fn a_theme_mode_picks_one_side() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{"theme": {"mode": "dark", "light": "a", "dark": "b"}}"#,
    );
    assert_eq!(home.load().theme, ThemeChoice::Single("b".into()));
    home.write("settings.json", r#"{"theme": "nord"}"#);
    assert_eq!(home.load().theme, ThemeChoice::Single("nord".into()));
}

#[test]
fn a_bad_nested_value_falls_back_alone() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{"font": {"size": "big", "family": "X"}}"#,
    );
    let config = home.load();
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.font_family.as_deref(), Some("X"));
    let problems = messages(&config);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("font.size"), "{problems:?}");
}

#[test]
fn unknown_keys_are_problems() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{"fnot": {"size": 3}, "font": {"sise": 3, "size": 15}}"#,
    );
    let config = home.load();
    assert_eq!(config.font_size, 15.);
    let problems = messages(&config);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems.iter().any(|p| p.starts_with("fnot")),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.starts_with("font.sise")),
        "{problems:?}"
    );
}

#[test]
fn a_bad_palette_entry_falls_back_alone() {
    let home = Home::new();
    home.write(
        "settings.json",
        r##"{"colors": {"palette": {"1": "#00ff00", "2": "green", "300": "#000000"}}}"##,
    );
    let config = home.load();
    assert_eq!(config.overrides.palette[1], Some(Rgb(0, 0xff, 0)));
    assert_eq!(config.overrides.palette[2], None);
    assert_eq!(config.problems.len(), 2, "{:?}", config.problems);
}

#[test]
fn a_broken_file_is_one_problem_and_absent() {
    let home = Home::new();
    let path = home.write("settings.json", r#"{"font": {"size": 15}"#);
    home.write(
        "keymap.json",
        r#"{"bindings": [{"context": "Workspace", "bindings": {"cmd-k": "zoom"}}]}"#,
    );
    let config = home.load();
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
    assert_eq!(config.problems[0].file.as_deref(), Some(path.as_path()));
    assert_eq!(config.keybinds.len(), 1, "the keymap still applies");
}

#[test]
fn out_of_range_values_are_problems() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{"font": {"size": 300}, "window": {"padding": [8, 300]}, "scrollback_lines": 5}"#,
    );
    let config = home.load();
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.padding, (8., 6.));
    assert_eq!(config.scrollback_lines, 10_000);
    let problems = messages(&config);
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems.iter().any(|p| p.starts_with("font.size")));
    assert!(problems.iter().any(|p| p.starts_with("window.padding")));
}

#[test]
fn the_old_config_file_is_reported() {
    let home = Home::new();
    home.write("config", "font-size = 20\n");
    let config = home.load();
    assert_eq!(config.font_size, 13.);
    let problems = messages(&config);
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("settings.json"), "{problems:?}");
}

#[test]
fn triggers_in_gpui_syntax() {
    let t = |s: &str| Trigger::parse(s).map(|t| t.to_gpui());
    assert_eq!(t("cmd-shift-p").unwrap(), "shift-cmd-p");
    assert_eq!(t("ctrl-a").unwrap(), "ctrl-a");
    assert_eq!(t("cmd--").unwrap(), "cmd--");
    assert_eq!(t("-").unwrap(), "-");
    assert_eq!(t("cmd-shift-=").unwrap(), "shift-cmd-=");
    assert_eq!(t("alt-enter").unwrap(), "alt-enter");
    assert_eq!(t("H").unwrap(), "shift-h");
    assert_eq!(t("é").unwrap(), "é");
    assert!(t("hyper-a").is_err());
    assert!(t("ctrl-bracket_left").is_err());
    assert!(t("ctrl+a").is_err());
}

#[test]
fn keymap_blocks_by_context() {
    let home = Home::new();
    home.write(
        "keymap.json",
        r#"{
          "$schema": "./schemas/keymap.json",
          "bindings": [
            // direct keys
            { "context": "Workspace", "bindings": {
                "cmd-k": "zoom", "cmd-shift-1": ["goto_tab", 3], "cmd-d": null } },
            { "context": "Prefix", "bindings": { "y": ["send_text", "yes\n"] } },
          ],
        }"#,
    );
    let config = home.load();
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    let key = |s: &str| Trigger::parse(s).unwrap();
    // Keys in one block are unique, so their order there carries nothing.
    let mut keybinds = config.keybinds.clone();
    keybinds.sort_by_key(|(t, _)| t.to_gpui());
    assert_eq!(
        keybinds,
        [
            (key("cmd-d"), BindAction::Unbind),
            (key("cmd-k"), BindAction::Action("zoom".into(), None)),
            (
                key("cmd-shift-1"),
                BindAction::Action("goto_tab".into(), Some(3))
            ),
        ]
    );
    assert_eq!(
        config.prefix_binds,
        [(key("y"), BindAction::Text("yes\n".into()))]
    );
}

#[test]
fn a_bad_binding_drops_alone() {
    let home = Home::new();
    home.write(
        "keymap.json",
        r#"{"bindings": [{ "context": "Workspace", "bindings": {
            "cmd-k": "zoom", "cmd-j": "fly", "cmd-l": ["goto_tab", 11],
            "hyper-x": "zoom", "cmd-m": ["send_text", 4], "cmd-n": "goto_tab",
            "cmd-o": ["goto_tab", 10], "cmd-p": "restore_pane", "cmd-q": ["restore_pane", 10],
            "cmd-r": ["restore_pane", 2], "cmd-s": "minimize_pane", "cmd-t": "add_pane" } }]}"#,
    );
    let config = home.load();
    assert_eq!(config.keybinds.len(), 4, "{:?}", config.keybinds);
    assert_eq!(config.problems.len(), 8, "{:?}", config.problems);
    assert!(config.keybinds.contains(&(
        Trigger::parse("cmd-r").unwrap(),
        BindAction::Action("restore_pane".into(), Some(2))
    )));
}

#[test]
fn an_unknown_context_drops_its_block() {
    let home = Home::new();
    home.write(
        "keymap.json",
        r#"{"bindings": [{ "context": "Editor", "bindings": { "cmd-k": "zoom" } },
            { "context": "Workspace", "bindings": { "cmd-j": "zoom" } }]}"#,
    );
    let config = home.load();
    assert_eq!(config.keybinds.len(), 1);
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
}

#[test]
fn a_bare_array_or_an_unknown_key_is_a_problem() {
    let home = Home::new();
    home.write(
        "keymap.json",
        r#"[{ "context": "Workspace", "bindings": { "cmd-k": "zoom" } }]"#,
    );
    let config = home.load();
    assert!(config.keybinds.is_empty());
    let problems = messages(&config);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("\"bindings\""), "{problems:?}");
    home.write(
        "keymap.json",
        r#"{"bindigns": [], "bindings": [{ "context": "Workspace", "bindings": { "cmd-k": "zoom" } }]}"#,
    );
    let config = home.load();
    assert_eq!(config.keybinds.len(), 1);
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
}

fn colors_for(home: &Home, dark: bool) -> (sh1ft_config::Colors, Vec<sh1ft_config::Problem>) {
    let config = home.load();
    resolve_theme(&config, dark, &home.sources().themes())
}

#[test]
fn built_in_themes_keep_their_colors() {
    let home = Home::new();
    let (dark, problems) = colors_for(&home, true);
    assert!(problems.is_empty());
    assert_eq!(dark.background, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(dark.foreground, Some(Rgb(0xe2, 0xe0, 0xea)));
    assert_eq!(dark.palette[1], Some(Rgb(0xe0, 0x70, 0x7c)));
    let (light, _) = colors_for(&home, false);
    assert_eq!(light.background, Some(Rgb(0xfb, 0xfa, 0xf8)));
    assert_eq!(light.palette[1], Some(Rgb(0xb0, 0x44, 0x52)));
    for (name, _) in sh1ft_config::BUILT_IN {
        home.write("settings.json", &format!(r#"{{"theme": "{name}"}}"#));
        let (colors, problems) = colors_for(&home, true);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        assert!(colors.palette[..16].iter().all(Option::is_some), "{name}");
    }
    home.write("settings.json", r#"{"theme": "catppuccin-mocha"}"#);
    assert_eq!(
        colors_for(&home, true).0.background,
        Some(Rgb(0x1e, 0x1e, 0x2e))
    );
}

#[test]
fn a_user_theme_wins_over_a_built_in_one() {
    let home = Home::new();
    home.write(
        "themes/sh1ft-dark.json",
        r##"{"name": "Mine", "appearance": "dark",
             "colors": {"background": "#010203", "palette": ["#000000", "#ffffff"]}}"##,
    );
    let (colors, problems) = colors_for(&home, true);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(colors.background, Some(Rgb(1, 2, 3)));
    assert_eq!(colors.palette[1], Some(Rgb(0xff, 0xff, 0xff)));
}

#[test]
fn a_missing_or_broken_theme_falls_back_with_a_problem() {
    let home = Home::new();
    home.write("settings.json", r#"{"theme": "nord"}"#);
    let (colors, problems) = colors_for(&home, true);
    assert_eq!(colors.background, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(problems.len(), 1);
    home.write("themes/nord.json", "{ not json");
    let (colors, problems) = colors_for(&home, true);
    assert_eq!(colors.background, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert!(!problems.is_empty());
}

#[test]
fn a_bad_theme_color_keeps_the_default_one() {
    let home = Home::new();
    home.write("settings.json", r#"{"theme": "nord"}"#);
    home.write(
        "themes/nord.json",
        r##"{"colors": {"background": "blue", "foreground": "#eceff4"}}"##,
    );
    let (colors, problems) = colors_for(&home, true);
    assert_eq!(colors.background, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(colors.foreground, Some(Rgb(0xec, 0xef, 0xf4)));
    assert_eq!(problems.len(), 1, "{problems:?}");
}

#[test]
fn a_pair_missing_one_side_uses_the_built_in_default() {
    let home = Home::new();
    home.write(
        "settings.json",
        r#"{"theme": {"dark": "catppuccin-mocha"}}"#,
    );
    let config = home.load();
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert_eq!(
        config.theme,
        ThemeChoice::LightDark {
            light: "sh1ft-light".into(),
            dark: "catppuccin-mocha".into()
        }
    );
}

#[test]
fn overrides_layer_on_theme() {
    let home = Home::new();
    home.write(
        "settings.json",
        r##"{"theme": "sh1ft-dark", "colors": {"foreground": "#ffffff", "palette": {"3": "#000001"}}}"##,
    );
    let (colors, _) = colors_for(&home, true);
    assert_eq!(colors.background, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(colors.foreground, Some(Rgb(0xff, 0xff, 0xff)));
    assert_eq!(colors.palette[3], Some(Rgb(0, 0, 1)));
    assert_eq!(colors.palette[1], Some(Rgb(0xe0, 0x70, 0x7c)));
}

#[test]
fn changed_sees_a_new_mtime() {
    let home = Home::new();
    let path = home.write("settings.json", "{}");
    let theme = home.write("themes/sh1ft-dark.json", "{}");
    let config = home.load();
    assert!(!changed(&config));
    for file in [&path, &theme] {
        let later = SystemTime::now() + Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(changed(&config), "{}", file.display());
    }
    // A file that appears counts too.
    let config = home.load();
    home.write("keymap.json", r#"{"bindings": []}"#);
    assert!(changed(&config));
}

#[test]
fn schemas_describe_the_files() {
    let all = schema::all();
    let names: Vec<&str> = all.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ["settings.json", "keymap.json", "theme.json"]);
    for (name, text) in &all {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(value.is_object(), "{name}");
    }
    let settings = &all[0].1;
    assert!(settings.contains("\"font\""));
    assert!(
        settings.contains("Points to add to each line"),
        "field docs"
    );
    assert!(all[1].1.contains("keep_awake"), "actions listed");
    assert!(!all[1].1.contains("toggle_pin"), "no dropped action");
}

#[test]
fn schemas_are_written_only_when_changed() {
    let dir = tempfile::tempdir().unwrap();
    let schemas = dir.path().join("schemas");
    schema::write(&schemas).unwrap();
    let file = schemas.join("settings.json");
    let then = SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(then)
        .unwrap();
    schema::write(&schemas).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), then);
    fs::write(&file, "{}").unwrap();
    schema::write(&schemas).unwrap();
    assert_ne!(fs::read_to_string(&file).unwrap(), "{}");
}

#[test]
fn the_starter_files_point_to_their_schemas() {
    let home = Home::new();
    home.write("settings.json", sh1ft_config::STARTER_SETTINGS);
    home.write("keymap.json", sh1ft_config::STARTER_KEYMAP);
    let config = home.load();
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert!(sh1ft_config::STARTER_SETTINGS.contains("./schemas/settings.json"));
    assert!(sh1ft_config::STARTER_KEYMAP.contains(r#""$schema": "./schemas/keymap.json""#));
}

/// WCAG contrast ratio of two colors.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let luminance = |Rgb(r, g, b): Rgb| {
        let linear = |c: u8| {
            let c = f64::from(c) / 255.;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    };
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The colors and problems of a theme file named "nord", read through the settings.
fn colors_of_file(text: &str) -> (sh1ft_config::Colors, Vec<sh1ft_config::Problem>) {
    let home = Home::new();
    home.write("settings.json", r#"{"theme": "nord"}"#);
    home.write("themes/nord.json", text);
    colors_for(&home, true)
}

#[test]
fn the_built_in_dark_theme_names_every_role() {
    let ui = default_theme(true).ui;
    assert_eq!(ui.window, Some(Rgb(0x17, 0x16, 0x1d)));
    assert_eq!(ui.card, Some(Rgb(0x1f, 0x1e, 0x27)));
    assert_eq!(ui.accent, Some(Rgb(0x8c, 0xc3, 0xcc)));
    assert_eq!(
        ui.shadow,
        Some(Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0x80
        })
    );
    assert_eq!(ui.projects.len(), 6);
    let light = default_theme(false).ui;
    assert_eq!(light.attention, Some(Rgb(0xa8, 0x65, 0x0f)));
    assert_eq!(
        light.shadow,
        Some(Rgba {
            r: 0x36,
            g: 0x33,
            b: 0x4a,
            a: 0x1f
        })
    );
    assert_eq!(light.projects.len(), 6);
    for ui in [&ui, &light] {
        let roles = [
            ui.window,
            ui.card,
            ui.raised,
            ui.chip,
            ui.hairline,
            ui.divider,
            ui.text,
            ui.muted,
            ui.faint,
            ui.accent,
            ui.attention,
            ui.success,
            ui.danger,
            ui.warm,
            ui.added_bg,
            ui.removed_bg,
        ];
        assert!(roles.iter().all(Option::is_some), "{ui:?}");
    }
}

#[test]
fn the_built_in_terminal_background_is_the_card() {
    for dark in [true, false] {
        let t = default_theme(dark);
        assert_eq!(t.background, t.ui.card);
        assert_eq!(t.foreground, t.ui.text);
        assert_eq!(t.cursor, t.ui.accent);
        assert_eq!(t.selection_foreground, t.ui.text);
    }
}

#[test]
fn built_in_palettes_read_on_the_card() {
    for dark in [true, false] {
        let t = default_theme(dark);
        let card = t.background.unwrap();
        for slot in (1..16).filter(|s| *s != 8) {
            let c = t.palette[slot].unwrap();
            assert!(contrast(c, card) >= 4.5, "dark={dark} slot={slot}");
        }
    }
}

#[test]
fn a_partial_ui_block_keeps_the_rest_derived() {
    let (colors, problems) = colors_of_file(r##"{ "colors": {}, "ui": { "accent": "#ff0000" } }"##);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(colors.ui.accent, Some(Rgb(255, 0, 0)));
    assert_eq!(colors.ui.card, None);
    assert!(colors.ui.projects.is_empty());
}

#[test]
fn a_bad_ui_color_is_a_problem_and_the_rest_applies() {
    let (colors, problems) =
        colors_of_file(r##"{ "colors": {}, "ui": { "accent": "red", "muted": "#808080" } }"##);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].message.starts_with("ui.accent"), "{problems:?}");
    assert_eq!(colors.ui.muted, Some(Rgb(128, 128, 128)));
    assert_eq!(colors.ui.accent, None);
}

#[test]
fn an_unknown_ui_key_or_a_bad_project_is_a_problem() {
    let (colors, problems) = colors_of_file(
        r##"{ "ui": { "glass": "#000000", "shadow": "#00000040",
                      "projects": ["#010203", "nope", "#040506"] } }"##,
    );
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert_eq!(
        colors.ui.shadow,
        Some(Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0x40
        })
    );
    assert_eq!(colors.ui.projects, [Rgb(1, 2, 3), Rgb(4, 5, 6)]);
}

#[test]
fn catppuccin_has_no_ui_block() {
    let home = Home::new();
    home.write("settings.json", r#"{"theme": "catppuccin-mocha"}"#);
    assert_eq!(colors_for(&home, true).0.ui, UiColors::default());
}

#[test]
fn a_user_theme_does_not_inherit_the_built_in_ui() {
    let home = Home::new();
    home.write(
        "themes/sh1ft-dark.json",
        r##"{"colors": {"background": "#010203"}}"##,
    );
    let (colors, problems) = colors_for(&home, true);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(colors.background, Some(Rgb(1, 2, 3)));
    assert_eq!(colors.ui, UiColors::default());
}

#[test]
fn settings_overrides_keep_the_theme_ui() {
    let home = Home::new();
    home.write(
        "settings.json",
        r##"{"theme": "sh1ft-dark", "colors": {"foreground": "#ffffff"}}"##,
    );
    assert_eq!(colors_for(&home, true).0.ui, default_theme(true).ui);
}

#[test]
fn colors_with_alpha_parse() {
    assert_eq!(
        parse_color_alpha("#36334A1F"),
        Ok(Rgba {
            r: 0x36,
            g: 0x33,
            b: 0x4a,
            a: 0x1f
        })
    );
    assert_eq!(parse_color_alpha("#fff").map(|c| c.a), Ok(255));
    assert_eq!(
        parse_color_alpha("#102030").map(|c| (c.r, c.a)),
        Ok((0x10, 255))
    );
    assert!(parse_color_alpha("#1234567").is_err());
}

#[test]
fn the_theme_schema_lists_the_ui_roles() {
    let all = schema::all();
    let theme = &all[2].1;
    for role in ["\"ui\"", "\"added_bg\"", "\"shadow\"", "\"projects\""] {
        assert!(theme.contains(role), "{role}");
    }
}
