//! Reading, layering and resolving the config.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sh1ft_config::{
    BindAction, CellAdjust, CopyOnSelect, CursorStyle, Glass, KeymapMode, Rgb, Sources,
    ThemeChoice, Trigger, changed, load, resolve_theme,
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

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn sources(&self) -> Sources {
        Sources::for_home(self.path(), None)
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let path = self.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn ghostty(&self, text: &str) -> PathBuf {
        self.write(".config/ghostty/config", text)
    }

    fn sh1ft(&self, text: &str) -> PathBuf {
        self.write(".config/sh1ft/config", text)
    }
}

const OWNER: &str = r#"
# the owner's Ghostty keys
font-family = JetBrainsMonoNerdFont
font-size = 14
font-thicken = true
adjust-cell-height = 2
theme = light:catppuccin-latte.conf,dark:catppuccin-macchiato.conf
background-opacity = 0.75
background-blur-radius = 40
macos-titlebar-style = transparent
window-padding-x = 10
window-padding-y = 8
cursor-style = bar
cursor-style-blink = true
cursor-opacity = 0.8
mouse-hide-while-typing = true
copy-on-select = clipboard
quick-terminal-position = top
clipboard-paste-protection = true
scrollback-limit = 25000000
keybind = shift+enter=text:\\\n\r
"#;

#[test]
fn empty_sources_give_defaults() {
    let home = Home::new();
    let config = load(&home.sources());
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.keymap, KeymapMode::Default);
    assert_eq!(config.prefix, Trigger::parse("ctrl+a").unwrap());
    assert_eq!(config.prefix_repeat_ms, 500);
    assert_eq!(config.scrollback_lines, 10_000);
    assert!(config.clipboard_write);
    assert!(config.paste_protection);
    assert!(config.problems.is_empty(), "{:?}", config.problems);
}

#[test]
fn owner_ghostty_config_is_read() {
    let home = Home::new();
    home.ghostty(OWNER);
    let config = load(&home.sources());
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert_eq!(config.font_family.as_deref(), Some("JetBrainsMonoNerdFont"));
    assert_eq!(config.font_size, 14.);
    assert_eq!(config.cell_height, CellAdjust::Points(2.));
    assert_eq!(
        config.theme,
        ThemeChoice::LightDark {
            light: "catppuccin-latte.conf".into(),
            dark: "catppuccin-macchiato.conf".into(),
        }
    );
    assert_eq!(config.background_opacity, 0.75);
    assert!(config.blur);
    assert_eq!(config.padding, (10., 8.));
    assert_eq!(config.cursor.style, CursorStyle::Bar);
    assert!(config.cursor.blink);
    assert_eq!(config.cursor.opacity, 0.8);
    assert_eq!(config.copy_on_select, CopyOnSelect::Clipboard);
    assert_eq!(config.scrollback_lines, 100_000);
    assert_eq!(
        config.keybinds,
        vec![(
            Trigger::parse("shift+enter").unwrap(),
            BindAction::Text("\\\n\r".into())
        )]
    );
}

#[test]
fn sh1ft_file_wins_over_ghostty() {
    let home = Home::new();
    home.ghostty("font-size = 14\nfont-family = A\n");
    home.sh1ft("font-size = 12\nfont-family = B\n");
    let config = load(&home.sources());
    assert_eq!(config.font_size, 12.);
    assert_eq!(config.font_family.as_deref(), Some("B"));
}

#[test]
fn config_file_includes_follow_and_cycles_are_refused() {
    let home = Home::new();
    home.write(".config/ghostty/a", "font-size = 15\nconfig-file = b\n");
    home.write(
        ".config/ghostty/b",
        "window-padding-x = 4\nconfig-file = a\n",
    );
    home.ghostty("config-file = a\nconfig-file = ?nowhere\n");
    let config = load(&home.sources());
    assert_eq!(config.font_size, 15.);
    assert_eq!(config.padding.0, 4.);
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
    assert!(config.problems[0].message.contains("cycle"));

    home.ghostty("config-file = missing\n");
    let config = load(&home.sources());
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
}

#[test]
fn unknown_sh1ft_action_is_a_problem_with_line() {
    let home = Home::new();
    let file = home.sh1ft("\n\nkeybind = cmd+k=frobnicate\n");
    let config = load(&home.sources());
    assert_eq!(config.problems.len(), 1);
    assert_eq!(config.problems[0].line, Some(3));
    assert_eq!(config.problems[0].file.as_deref(), Some(file.as_path()));

    let home = Home::new();
    home.ghostty("keybind = cmd+k=toggle_quick_terminal\nkeybind = global:cmd+grave_accent=toggle_quick_terminal\n");
    let config = load(&home.sources());
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert!(
        config
            .keybinds
            .iter()
            .all(|(_, a)| matches!(a, BindAction::Ignored(_)))
    );
}

#[test]
fn bad_values_are_problems_not_crashes() {
    let home = Home::new();
    home.sh1ft("font-size = big\nbackground = #zzz\npalette = 300=#ffffff\n");
    let config = load(&home.sources());
    assert_eq!(config.problems.len(), 3, "{:?}", config.problems);
    assert_eq!(config.font_size, 13.);
    assert_eq!(config.overrides.background, None);
}

#[test]
fn theme_lookup_order() {
    let home = Home::new();
    home.write(".config/sh1ft/themes/mine", "background = #010101\n");
    home.write(".config/ghostty/themes/mine", "background = #020202\n");
    home.write(
        ".config/ghostty/themes/other.conf",
        "background = #030303\n",
    );
    home.write(".config/ghostty/themes/plain", "background = #040404\n");
    let sources = home.sources();
    let bg = |theme: &str| {
        home.sh1ft(&format!("theme = {theme}\n"));
        let config = load(&sources);
        let (colors, problems) = resolve_theme(&config, true, &sources.theme_dirs);
        (colors.background, problems.len())
    };
    assert_eq!(bg("mine"), (Some(Rgb(1, 1, 1)), 0));
    assert_eq!(bg("other.conf"), (Some(Rgb(3, 3, 3)), 0));
    assert_eq!(bg("other"), (Some(Rgb(3, 3, 3)), 0));
    assert_eq!(bg("plain.conf"), (Some(Rgb(4, 4, 4)), 0));
    assert_eq!(bg("catppuccin-mocha"), (Some(Rgb(0x1e, 0x1e, 0x2e)), 0));
    let (missing, problems) = bg("nowhere");
    assert_eq!(problems, 1);
    assert_eq!(
        missing,
        Some(Rgb(0x16, 0x18, 0x1d)),
        "built-in dark default"
    );
}

#[test]
fn theme_files_give_colors_only() {
    let home = Home::new();
    home.write(
        ".config/sh1ft/themes/sneaky",
        "background = #101010\nkeybind = cmd+k=text:x\nconfig-file = other\nfont-size = 40\n",
    );
    home.sh1ft("theme = sneaky\n");
    let sources = home.sources();
    let config = load(&sources);
    let (colors, problems) = resolve_theme(&config, true, &sources.theme_dirs);
    assert_eq!(colors.background, Some(Rgb(16, 16, 16)));
    assert!(problems.is_empty(), "{problems:?}");
    assert!(config.keybinds.is_empty());
    assert_eq!(config.font_size, 13.);
}

#[test]
fn light_dark_resolution() {
    let home = Home::new();
    home.sh1ft("theme = light:catppuccin-latte.conf,dark:catppuccin-macchiato.conf\n");
    let sources = home.sources();
    let config = load(&sources);
    let (dark, _) = resolve_theme(&config, true, &sources.theme_dirs);
    let (light, _) = resolve_theme(&config, false, &sources.theme_dirs);
    assert_eq!(dark.background, Some(Rgb(0x24, 0x27, 0x3a)));
    assert_eq!(light.background, Some(Rgb(0xef, 0xf1, 0xf5)));
    assert_eq!(dark.palette[4], Some(Rgb(0x8a, 0xad, 0xf4)));
}

#[test]
fn overrides_layer_on_theme() {
    let home = Home::new();
    home.sh1ft("theme = catppuccin-mocha\nbackground = 000000\npalette = 1=#ff0000\n");
    let sources = home.sources();
    let config = load(&sources);
    let (colors, _) = resolve_theme(&config, true, &sources.theme_dirs);
    assert_eq!(colors.background, Some(Rgb(0, 0, 0)));
    assert_eq!(colors.palette[1], Some(Rgb(255, 0, 0)));
    assert_eq!(colors.foreground, Some(Rgb(0xcd, 0xd6, 0xf4)));
}

#[test]
fn trigger_parse_and_gpui_names() {
    let gpui = |s: &str| Trigger::parse(s).unwrap().to_gpui();
    assert_eq!(gpui("super+shift+d"), "shift-cmd-d");
    assert_eq!(gpui("ctrl+a"), "ctrl-a");
    assert_eq!(gpui("shift+enter"), "shift-enter");
    assert_eq!(gpui("ctrl+bracket_left"), "ctrl-[");
    assert_eq!(gpui("cmd+alt+arrow_left"), "alt-cmd-left");
    assert!(Trigger::parse("ctrl+").is_err());
}

#[test]
fn prefix_binds_and_clear() {
    let home = Home::new();
    home.sh1ft("keymap = prefix\nprefix = ctrl+b\nprefix-bind = clear\nprefix-bind = v=split_right\nprefix-bind = ==zoom\n");
    let config = load(&home.sources());
    assert!(config.problems.is_empty(), "{:?}", config.problems);
    assert_eq!(config.keymap, KeymapMode::Prefix);
    assert_eq!(config.prefix, Trigger::parse("ctrl+b").unwrap());
    assert!(config.clear_prefix_defaults);
    assert_eq!(
        config.prefix_binds,
        vec![
            (
                Trigger::parse("v").unwrap(),
                BindAction::Action("split_right".into(), None)
            ),
            (
                Trigger::parse("=").unwrap(),
                BindAction::Action("zoom".into(), None)
            ),
        ]
    );
}

#[test]
fn goto_tab_takes_a_number() {
    let home = Home::new();
    home.sh1ft("keybind = cmd+3=goto_tab:3\nkeybind = cmd+4=goto_tab:99\nkeybind = cmd+5=unbind\n");
    let config = load(&home.sources());
    assert_eq!(config.problems.len(), 1, "{:?}", config.problems);
    assert_eq!(
        config.keybinds,
        vec![
            (
                Trigger::parse("cmd+3").unwrap(),
                BindAction::Action("goto_tab".into(), Some(3))
            ),
            (Trigger::parse("cmd+5").unwrap(), BindAction::Unbind),
        ]
    );
}

#[test]
fn macos_glass_asks_for_the_glass_and_a_blur() {
    let home = Home::new();
    for (value, glass) in [
        ("macos-glass-regular", Some(Glass::Regular)),
        ("macos-glass-clear", Some(Glass::Clear)),
        ("true", None),
        ("20", None),
        ("false", None),
    ] {
        home.ghostty(&format!("background-blur = {value}\n"));
        let config = load(&home.sources());
        assert_eq!(config.glass, glass, "{value}");
        assert_eq!(config.blur, value != "false", "{value}");
        assert!(config.problems.is_empty(), "{value}");
    }
    assert_eq!(load(&Home::new().sources()).glass, None);
}

#[test]
fn clipboard_write_ask_means_deny() {
    let home = Home::new();
    home.ghostty("clipboard-write = ask\n");
    let config = load(&home.sources());
    assert!(!config.clipboard_write);
    assert!(config.problems.is_empty());
}

#[test]
fn changed_sees_a_new_mtime() {
    let home = Home::new();
    let file = home.sh1ft("font-size = 12\n");
    let config = load(&home.sources());
    assert!(!changed(&config));
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(later)
        .unwrap();
    assert!(changed(&config));

    let config = load(&home.sources());
    assert!(!changed(&config));
    home.ghostty("font-size = 9\n");
    assert!(changed(&config), "a file that appears counts");
}

#[test]
fn unreadable_include_is_a_problem() {
    let home = Home::new();
    fs::create_dir_all(home.path().join(".config/ghostty/folder")).unwrap();
    home.ghostty("config-file = folder\nconfig-file = ?folder\nconfig-file = /dev/zero\n");
    let config = load(&home.sources());
    // `?` excuses a missing file, not one that cannot be read.
    assert_eq!(config.problems.len(), 3, "{:?}", config.problems);
    assert!(config.problems.iter().all(|p| p.line.is_some()));
}
