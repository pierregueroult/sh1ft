//! The config read, resolved for the system appearance, and reloaded.

use std::fs;

use gpui::TestAppContext;
use sh1ft::appearance::{ConfigState, appearance_from, install, line_height_for, reload, set_dark};
use sh1ft_config::{CellAdjust, Sources, load, resolve_theme};
use sh1ft_term::{Appearance, CursorShape, Rgb};

fn home_with(config: &str) -> (tempfile::TempDir, Sources) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".config/sh1ft/settings.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, config).unwrap();
    let sources = Sources::for_home(dir.path(), None);
    (dir, sources)
}

#[test]
fn light_and_dark_follow_the_system() {
    let (_dir, sources) = home_with(
        r#"{"theme": {"light": "catppuccin-latte", "dark": "catppuccin-macchiato"},
            "cursor": {"style": "bar"}, "font": {"size": 14}}"#,
    );
    let config = load(&sources);
    let (dark, _) = resolve_theme(&config, true, &sources.themes());
    let (light, _) = resolve_theme(&config, false, &sources.themes());
    let dark = appearance_from(&config, &dark);
    let light = appearance_from(&config, &light);
    assert_eq!(
        dark.background,
        Rgb {
            r: 0x24,
            g: 0x27,
            b: 0x3a
        }
    );
    assert_eq!(
        light.background,
        Rgb {
            r: 0xef,
            g: 0xf1,
            b: 0xf5
        }
    );
    assert_eq!(
        dark.palette[1],
        Rgb {
            r: 0xed,
            g: 0x87,
            b: 0x96
        }
    );
    assert_eq!(dark.cursor_style, CursorShape::Bar);
    assert_eq!(dark.font_size, 14.);
}

#[test]
fn line_height_matches_the_old_default_and_adjusts() {
    assert_eq!(line_height_for(13., CellAdjust::Points(0.)), 17.);
    assert_eq!(line_height_for(14., CellAdjust::Points(2.)), 20.);
    assert_eq!(line_height_for(14., CellAdjust::Percent(10.)), 20.);
}

#[gpui::test]
fn reload_applies_new_font_size(cx: &mut TestAppContext) {
    let (_dir, sources) = home_with(r#"{"font": {"size": 12}}"#);
    cx.update(|cx| install(cx, load(&sources), sources.clone(), true));
    let size = |cx: &mut TestAppContext| cx.update(|cx| cx.global::<Appearance>().font_size);
    assert_eq!(size(cx), 12.);
    let file = sources.settings();
    fs::write(&file, r#"{"font": {"size": 18}}"#).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(later)
        .unwrap();
    cx.update(|cx| reload(cx, false));
    assert_eq!(size(cx), 18.);
}

#[gpui::test]
fn unchanged_files_are_not_read_again(cx: &mut TestAppContext) {
    let (_dir, sources) = home_with(r#"{"theme": "nowhere"}"#);
    cx.update(|cx| install(cx, load(&sources), sources.clone(), true));
    let problems =
        |cx: &mut TestAppContext| cx.update(|cx| cx.global::<ConfigState>().problems.len());
    assert_eq!(problems(cx), 1, "the missing theme");
    cx.update(|cx| set_dark(cx, false));
    cx.update(|cx| reload(cx, false));
    assert_eq!(problems(cx), 1);
    assert!(!cx.update(|cx| cx.global::<ConfigState>().dark()));
}

#[test]
fn font_family_matches_like_ghostty() {
    use sh1ft::appearance::match_family;
    let installed = vec![
        "Menlo".to_string(),
        "JetBrainsMono Nerd Font".to_string(),
        "JetBrainsMono Nerd Font Mono".to_string(),
    ];
    assert_eq!(
        match_family("JetBrainsMonoNerdFont", &installed).as_deref(),
        Some("JetBrainsMono Nerd Font")
    );
    assert_eq!(match_family("menlo", &installed).as_deref(), Some("Menlo"));
    assert_eq!(match_family("Nowhere Mono", &installed), None);
}
