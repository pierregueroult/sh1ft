//! Reading the JSON config, its keymap and themes.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use sh1ft_config::{
    BindAction, CellAdjust, CopyOnSelect, CursorStyle, Glass, KeymapMode, Rgb, Sources,
    ThemeChoice, Trigger, changed, load, resolve_theme, schema,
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
  "window": { "opacity": 0.8, "background": "glass", "padding": [10, 4] },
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
    assert_eq!(config.glass, None);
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
    assert_eq!(config.background_opacity, 0.8);
    assert!(config.blur);
    assert_eq!(config.glass, Some(Glass::Regular));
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
fn window_backgrounds() {
    let background = |value: &str| {
        let home = Home::new();
        home.write(
            "settings.json",
            &format!(r#"{{"window": {{"opacity": 0.9, "background": "{value}"}}}}"#),
        );
        let config = home.load();
        (config.blur, config.glass)
    };
    assert_eq!(background("opaque"), (false, None));
    assert_eq!(background("blur"), (true, None));
    assert_eq!(background("glass"), (true, Some(Glass::Regular)));
    assert_eq!(background("glass_clear"), (true, Some(Glass::Clear)));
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
        r#"{"font": {"size": 300}, "window": {"opacity": 2}, "scrollback_lines": 5}"#,
    );
    let config = home.load();
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.background_opacity, 1.);
    assert_eq!(config.scrollback_lines, 10_000);
    let problems = messages(&config);
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems.iter().any(|p| p.starts_with("font.size")));
    assert!(problems.iter().any(|p| p.starts_with("window.opacity")));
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
    assert_eq!(dark.background, Some(Rgb(0x16, 0x18, 0x1d)));
    assert_eq!(dark.foreground, Some(Rgb(0xd7, 0xda, 0xe0)));
    assert_eq!(dark.palette[1], Some(Rgb(0xe0, 0x6c, 0x75)));
    let (light, _) = colors_for(&home, false);
    assert_eq!(light.background, Some(Rgb(0xf7, 0xf7, 0xf5)));
    assert_eq!(light.palette[1], Some(Rgb(0xc8, 0x41, 0x4f)));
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
    assert_eq!(colors.background, Some(Rgb(0x16, 0x18, 0x1d)));
    assert_eq!(problems.len(), 1);
    home.write("themes/nord.json", "{ not json");
    let (colors, problems) = colors_for(&home, true);
    assert_eq!(colors.background, Some(Rgb(0x16, 0x18, 0x1d)));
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
    assert_eq!(colors.background, Some(Rgb(0x16, 0x18, 0x1d)));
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
    assert_eq!(colors.background, Some(Rgb(0x16, 0x18, 0x1d)));
    assert_eq!(colors.foreground, Some(Rgb(0xff, 0xff, 0xff)));
    assert_eq!(colors.palette[3], Some(Rgb(0, 0, 1)));
    assert_eq!(colors.palette[1], Some(Rgb(0xe0, 0x6c, 0x75)));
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
