//! The chrome around the terminals: one set of tokens, colors derived from the terminal theme so
//! the chrome belongs to the terminal.

use std::time::Duration;

use gpui::{
    App, Div, FontWeight, Hsla, IntoElement, ParentElement, Rgba, SharedString, Styled, div, px,
};
use sh1ft_config::UiColors;
use sh1ft_term::{Appearance, Rgb};

use crate::appearance::UiTheme;

/// Corner radius of controls and rows.
pub const RADIUS: f32 = 8.;
/// Corner radius of chips.
pub const CHIP_RADIUS: f32 = 6.;
/// A project's color dot, in a sidebar row and in the top bar's task pill.
pub const PROJECT_DOT: f32 = 7.;
/// Smallest text.
pub const TEXT_XS: f32 = 11.;
/// Small text: the pane bars.
pub const TEXT_SM: f32 = 12.;
/// Body text.
pub const TEXT_BODY: f32 = 13.;
/// The sidebar's default width, and the bounds a drag keeps it in.
pub const SIDEBAR_WIDTH: f32 = 272.;
pub const SIDEBAR_MIN: f32 = 220.;
pub const SIDEBAR_MAX: f32 = 420.;
/// What the terminals keep in a narrow window: a saved sidebar width gives way below it.
pub const CENTER_FLOOR: f32 = 360.;
/// Dragging the sidebar's edge below this width hides it.
pub const SIDEBAR_HIDE_BELOW: f32 = 160.;
/// Inset of the sidebar's content from its sides and its bottom.
pub const SIDEBAR_INSET: f32 = 12.;
/// Inset of a row's content from its sides.
pub const ROW_INSET: f32 = 10.;
/// The space between terminal cards, and between the top bar and the cards: the window's color
/// shows through it.
pub const GAP: f32 = 8.;
/// The main area's padding on its top, right and bottom (none on the left, by the sidebar).
pub const MAIN_PAD: f32 = 10.;
/// Corner radius of a terminal card.
pub const PANE_RADIUS: f32 = 10.;
/// Width of the focused card's ring, drawn outside the card: whole pixels, so it draws the same on
/// every side at 1x.
pub const FOCUS_RING: f32 = 2.;
/// Corner radius of a floating panel: the palette and the dialogs.
pub const OVERLAY_RADIUS: f32 = 12.;
/// Height of the bar at the top of every pane card.
pub const PANE_BAR: f32 = 28.;
/// Height of the window's top bar, above the cards.
pub const TOP_BAR: f32 = 32.;
/// The band at the top of the sidebar that holds the traffic lights; the window drags from the
/// native titlebar over it.
pub const TRAFFIC_BAND: f32 = 40.;
/// Where macOS draws the traffic lights, in the sidebar's top left corner.
pub const TRAFFIC_LIGHTS: (f32, f32) = (16., 17.);
/// A traffic light's frame as Accessibility reports it on macOS 26 at `TRAFFIC_LIGHTS`: 16 × 16,
/// one every 23 points, starting 1 point up and left of the position asked for. Older macOS
/// draws them smaller and closer: what sits right of them only gets more room.
const TRAFFIC_LIGHT: f32 = 16.;
const TRAFFIC_LIGHT_STEP: f32 = 23.;
/// The right edge of the last traffic light, from the window's left.
pub const TRAFFIC_LIGHTS_RIGHT: f32 =
    TRAFFIC_LIGHTS.0 - 1. + 2. * TRAFFIC_LIGHT_STEP + TRAFFIC_LIGHT;
/// The traffic lights' vertical center, from the window's top.
pub const TRAFFIC_LIGHTS_MIDDLE: f32 = TRAFFIC_LIGHTS.1 - 1. + TRAFFIC_LIGHT / 2.;
/// The brand (tile, then name) in the traffic band: this far right of the last traffic light.
pub const BRAND_GAP: f32 = 14.;
/// The brand tile's side, and the name's line height.
pub const BRAND_TILE: f32 = 20.;
/// The space between the tile and the name.
pub const BRAND_NAME_GAP: f32 = 8.;
/// The name's text size.
pub const BRAND_NAME: f32 = 15.;

/// Overlays come and go in this long, eased by [`ease`].
pub const OVERLAY_MS: Duration = Duration::from_millis(120);

/// `cubic-bezier(0.32, 0.72, 0, 1)`: quick start, long settle.
pub fn ease(t: f32) -> f32 {
    // Solve x(u) = t for the curve's parameter by bisection, then return y(u).
    let bezier = |a: f32, b: f32, u: f32| {
        let v = 1. - u;
        3. * v * v * u * a + 3. * v * u * u * b + u * u * u
    };
    let (mut lo, mut hi) = (0f32, 1f32);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.;
        if bezier(0.32, 0., mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier(0.72, 1., (lo + hi) / 2.)
}

pub fn hsla(c: Rgb) -> Hsla {
    Rgba {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: 1.,
    }
    .into()
}

/// `t` of the way from `from` to `to`.
fn mix(from: Rgb, to: Rgb, t: f32) -> Rgb {
    let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    Rgb {
        r: m(from.r, to.r),
        g: m(from.g, to.g),
        b: m(from.b, to.b),
    }
}

fn config_rgb(c: sh1ft_config::Rgb) -> Rgb {
    Rgb {
        r: c.0,
        g: c.1,
        b: c.2,
    }
}

/// Relative brightness, enough to tell a light background from a dark one.
fn luma(c: Rgb) -> f32 {
    0.2126 * f32::from(c.r) + 0.7152 * f32::from(c.g) + 0.0722 * f32::from(c.b)
}

/// The most project colors a theme gives.
const PROJECTS: usize = 6;

/// The background colors an agent's face picks from.
pub const FACE_COLORS: usize = 10;

/// The faces' backgrounds on a light theme: deep enough for the light head to stand out.
const FACES_LIGHT: [u32; FACE_COLORS] = [
    0x1f5f73, 0xc96442, 0xd9a441, 0x3d7a4a, 0x7a4cc2, 0xb3362b, 0x2f8f9d, 0xe07a5f, 0x5b6c8f,
    0x8c6a4f,
];

/// The same hues on a dark theme: lighter and calmer, so a face reads against a dark card
/// without glaring.
const FACES_DARK: [u32; FACE_COLORS] = [
    0x3f8296, 0xb8694c, 0xb98f45, 0x4f8a5b, 0x8566c0, 0xb0514a, 0x3f969f, 0xc27a64, 0x6c7ca0,
    0x957a62,
];

/// A face's head, one light tint per head shape (circle, square, triangle, diamond) so the shape
/// reads twice at 18 px, and its eyes and mouth: the same on every theme, the background
/// carries it.
const FACE_HEADS: [u32; 4] = [0xfdfbf7, 0xf7e2a6, 0xf8d4ca, 0xcfe9de];
const FACE_INK: u32 = 0x24211d;

/// A face color from its `0xrrggbb` value.
fn face_color(rgb: u32) -> Hsla {
    let [_, r, g, b] = rgb.to_be_bytes();
    hsla(Rgb { r, g, b })
}

/// The chrome's colors: the roles a theme's `ui` block names, each derived from the terminal
/// colors when the theme leaves it out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    /// Behind the sidebar and around the cards.
    pub window: Hsla,
    /// Pane cards and floating panels: the terminal background usually.
    pub card: Hsla,
    /// A selected row, the top bar's task pill.
    pub raised: Hsla,
    /// Chips and key caps.
    pub chip: Hsla,
    pub hover: Hsla,
    /// Borders.
    pub hairline: Hsla,
    /// The pane bar's bottom border.
    pub divider: Hsla,
    pub text: Hsla,
    /// Secondary text.
    pub muted: Hsla,
    /// Grips, disabled things, idle dots.
    pub faint: Hsla,
    pub accent: Hsla,
    /// What needs the user.
    pub attention: Hsla,
    pub success: Hsla,
    pub danger: Hsla,
    pub warm: Hsla,
    /// An added diff line's background.
    pub added_bg: Hsla,
    /// A removed diff line's background.
    pub removed_bg: Hsla,
    pub shadow: Hsla,
    /// The project colors; only the first `project_count` are used.
    pub projects: [Hsla; PROJECTS],
    project_count: usize,
    /// The agents' face backgrounds, tuned for a light or a dark theme.
    pub faces: [Hsla; FACE_COLORS],
    /// A face's head by shape, in [`crate::face::Head`]'s order, and its eyes and mouth.
    pub face_heads: [Hsla; 4],
    pub face_ink: Hsla,
}

impl Chrome {
    /// A status dot's color: working accent, done success, blocked attention, error danger,
    /// idle faint.
    pub fn status(&self, state: Option<&str>) -> Hsla {
        match state {
            Some("working") => self.accent,
            Some("done") => self.success,
            Some("blocked") => self.attention,
            Some("error") => self.danger,
            _ => self.faint,
        }
    }

    /// An added line in a diff.
    pub fn added(&self) -> Hsla {
        self.success
    }

    /// A removed line in a diff.
    pub fn removed(&self) -> Hsla {
        self.danger
    }

    /// A diff count in `color`, faint when it is zero: `-0` is no news.
    pub fn count(&self, n: u32, color: Hsla) -> Hsla {
        if n == 0 { self.faint } else { color }
    }

    /// A project's own color, the same for the same key on every launch.
    pub fn tint(&self, key: &str) -> Hsla {
        // FNV-1a: stable across runs, unlike the std hasher.
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        self.projects[(hash % self.project_count as u64) as usize]
    }
}

/// The project colors a theme lists, repeated to fill the slots, and how many it lists (at most
/// six); without a list, the palette's green, yellow, blue, magenta and cyan (red reads as an
/// error).
fn projects(a: &Appearance, listed: &[sh1ft_config::Rgb]) -> ([Hsla; PROJECTS], usize) {
    let colors: Vec<Hsla> = if listed.is_empty() {
        [2, 3, 4, 5, 6].map(|i| hsla(a.palette[i])).to_vec()
    } else {
        listed
            .iter()
            .take(PROJECTS)
            .map(|&c| hsla(config_rgb(c)))
            .collect()
    };
    let mut slots = [Hsla::default(); PROJECTS];
    for (slot, color) in slots.iter_mut().zip(colors.iter().cycle()) {
        *slot = *color;
    }
    (slots, colors.len())
}

/// The chrome for a terminal appearance and the theme's `ui` block: each role the block names,
/// else the spec's derivation from the terminal colors.
pub fn chrome(a: &Appearance, ui: &UiColors) -> Chrome {
    let (bg, fg) = (a.background, a.foreground);
    let dark = luma(bg) <= luma(fg);
    let black = Rgb { r: 0, g: 0, b: 0 };
    let role =
        |named: Option<sh1ft_config::Rgb>, derived: Rgb| hsla(named.map_or(derived, config_rgb));
    let shadow = ui.shadow.map_or_else(
        || {
            let mut shadow = hsla(black);
            shadow.a = if dark { 0.5 } else { 0.12 };
            shadow
        },
        |s| {
            Rgba {
                r: f32::from(s.r) / 255.,
                g: f32::from(s.g) / 255.,
                b: f32::from(s.b) / 255.,
                a: f32::from(s.a) / 255.,
            }
            .into()
        },
    );
    let (projects, project_count) = projects(a, &ui.projects);
    Chrome {
        window: role(ui.window, mix(bg, black, if dark { 0.04 } else { 0.06 })),
        card: role(ui.card, bg),
        raised: role(ui.raised, mix(bg, fg, 0.10)),
        chip: role(ui.chip, mix(bg, fg, 0.05)),
        hover: hsla(mix(bg, fg, 0.06)),
        hairline: role(ui.hairline, mix(bg, fg, 0.12)),
        divider: role(ui.divider, mix(bg, fg, 0.08)),
        text: role(ui.text, fg),
        muted: role(ui.muted, mix(bg, fg, 0.60)),
        faint: role(ui.faint, mix(bg, fg, 0.35)),
        accent: role(ui.accent, a.palette[4]),
        attention: role(ui.attention, a.palette[3]),
        success: role(ui.success, a.palette[2]),
        danger: role(ui.danger, a.palette[1]),
        warm: role(ui.warm, a.palette[9]),
        added_bg: role(ui.added_bg, mix(bg, a.palette[2], 0.15)),
        removed_bg: role(ui.removed_bg, mix(bg, a.palette[1], 0.15)),
        shadow,
        projects,
        project_count,
        faces: (if dark { FACES_DARK } else { FACES_LIGHT }).map(face_color),
        face_heads: FACE_HEADS.map(face_color),
        face_ink: face_color(FACE_INK),
    }
}

/// The chrome for the appearance and theme in force.
pub fn current(cx: &App) -> Chrome {
    let appearance = cx.try_global::<Appearance>().cloned().unwrap_or_default();
    let ui = cx
        .try_global::<UiTheme>()
        .map(|t| t.0.clone())
        .unwrap_or_default();
    chrome(&appearance, &ui)
}

/// The window's own color, under the sidebar and around the terminals.
pub fn backdrop(c: &Chrome) -> Hsla {
    c.window
}

/// Text on the accent: the card color.
pub fn on_accent(c: &Chrome) -> Hsla {
    c.card
}

/// A floating panel: card, hairline, [`OVERLAY_RADIUS`].
pub fn overlay(c: &Chrome) -> Div {
    div()
        .bg(c.card)
        .rounded(px(OVERLAY_RADIUS))
        .border_1()
        .border_color(c.hairline)
}

/// A small label in a color: the color for the text, a tint of it behind.
pub fn chip(text: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    let mut tint = color;
    tint.a = 0.16;
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(CHIP_RADIUS))
        .bg(tint)
        .text_size(px(TEXT_XS))
        .text_color(color)
        .child(text.into())
}

/// A key cap's size: `Small` in rows and buttons, `Large` in the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KbdSize {
    Small,
    Large,
}

impl KbdSize {
    /// The cap's minimum width and its height.
    pub fn px(self) -> f32 {
        match self {
            KbdSize::Small => 16.,
            KbdSize::Large => 18.,
        }
    }
}

/// A key cap's text size.
const KBD_TEXT: f32 = 10.;

/// One cap per part, side by side: `chip` fill, `hairline` border thicker at the bottom,
/// `muted` text.
pub fn kbd(parts: &[String], size: KbdSize, c: &Chrome) -> Div {
    caps(parts, size, |cap| {
        cap.bg(c.chip).border_color(c.hairline).text_color(c.muted)
    })
}

/// Caps on the accent button: outlined in the button's text color, no fill.
pub fn kbd_on_accent(parts: &[String], c: &Chrome) -> Div {
    let ink = on_accent(c);
    caps(parts, KbdSize::Small, |cap| {
        cap.border_color(ink).text_color(ink)
    })
}

fn caps(parts: &[String], size: KbdSize, paint: impl Fn(Div) -> Div) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .children(parts.iter().map(|part| paint(cap(part, size))))
}

fn cap(part: &str, size: KbdSize) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(size.px()))
        .h(px(size.px()))
        .px(px(4.))
        .border_1()
        .border_b_2()
        .rounded(px(4.))
        .text_size(px(KBD_TEXT))
        .line_height(px(KBD_TEXT + 2.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(part.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_caps_are_16_in_rows_and_18_in_the_palette() {
        assert_eq!(KbdSize::Small.px(), 16.);
        assert_eq!(KbdSize::Large.px(), 18.);
    }
    use sh1ft_config::{Config, UiColors};
    use sh1ft_term::{Appearance, Rgb};

    fn appearance(bg: Rgb, fg: Rgb) -> Appearance {
        Appearance {
            background: bg,
            foreground: fg,
            ..Appearance::default()
        }
    }

    fn appearance_of(colors: &sh1ft_config::Colors) -> Appearance {
        crate::appearance::appearance_from(&Config::default(), colors)
    }

    const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };

    #[test]
    fn the_built_in_ui_is_used_as_is() {
        let t = sh1ft_config::default_theme(true);
        let c = chrome(&appearance_of(&t), &t.ui);
        assert_eq!(
            c.window,
            hsla(Rgb {
                r: 0x17,
                g: 0x16,
                b: 0x1d
            })
        );
        assert_eq!(
            c.accent,
            hsla(Rgb {
                r: 0x8c,
                g: 0xc3,
                b: 0xcc
            })
        );
    }

    #[test]
    fn missing_roles_are_derived() {
        let ui = UiColors {
            accent: Some(sh1ft_config::Rgb(255, 0, 0)),
            ..Default::default()
        };
        let c = chrome(&appearance(BLACK, WHITE), &ui);
        assert_eq!(c.accent, hsla(Rgb { r: 255, g: 0, b: 0 }));
        assert_eq!(c.card, hsla(BLACK));
        assert!((c.raised.l - 0.10).abs() < 0.005);
    }

    #[test]
    fn the_window_sits_below_the_cards_in_both_modes() {
        let dark = chrome(
            &appearance(
                Rgb {
                    r: 30,
                    g: 30,
                    b: 40,
                },
                WHITE,
            ),
            &UiColors::default(),
        );
        assert!(dark.window.l < dark.card.l);
        let light = chrome(
            &appearance(
                Rgb {
                    r: 250,
                    g: 250,
                    b: 248,
                },
                BLACK,
            ),
            &UiColors::default(),
        );
        assert!(light.window.l < light.card.l);
    }

    #[test]
    fn chrome_mixes_follow_the_spec() {
        let c = chrome(&appearance(BLACK, WHITE), &UiColors::default());
        assert!((c.chip.l - 0.05).abs() < 0.005, "{:?}", c.chip);
        assert!((c.hover.l - 0.06).abs() < 0.005);
        assert!((c.divider.l - 0.08).abs() < 0.005);
        assert!((c.raised.l - 0.10).abs() < 0.005);
        assert!((c.hairline.l - 0.12).abs() < 0.005);
        assert!((c.faint.l - 0.35).abs() < 0.005);
        assert!((c.muted.l - 0.60).abs() < 0.005);
        assert!((c.muted.a - 1.).abs() < 0.001, "muted is opaque");
        assert!((c.text.l - 1.).abs() < 0.001);
        assert!((c.shadow.a - 0.5).abs() < 0.001);
    }

    #[test]
    fn light_theme_mixes_toward_dark() {
        let c = chrome(&appearance(WHITE, BLACK), &UiColors::default());
        assert!((c.window.l - 0.94).abs() < 0.005, "{:?}", c.window);
        assert!((c.raised.l - 0.90).abs() < 0.005, "{:?}", c.raised);
        assert!((c.shadow.a - 0.12).abs() < 0.001);
    }

    #[test]
    fn diff_washes_tint_the_card() {
        let a = appearance(BLACK, WHITE);
        let c = chrome(&a, &UiColors::default());
        let green = a.palette[2];
        let expected = Rgb {
            r: (f32::from(green.r) * 0.15).round() as u8,
            g: (f32::from(green.g) * 0.15).round() as u8,
            b: (f32::from(green.b) * 0.15).round() as u8,
        };
        assert_eq!(c.added_bg, hsla(expected));
        assert_eq!(c.added(), c.success);
        assert_eq!(c.removed(), c.danger);
    }

    #[test]
    fn a_project_keeps_its_color_and_never_takes_danger() {
        let a = appearance(BLACK, WHITE);
        let c = chrome(&a, &UiColors::default());
        let allowed: Vec<Hsla> = [2, 3, 4, 5, 6].map(|i| hsla(a.palette[i])).to_vec();
        for key in [
            "/a",
            "/b/c",
            "/Users/me/code/sh1ft",
            "",
            "/tmp/one",
            "/tmp/two",
        ] {
            assert_eq!(c.tint(key), c.tint(key));
            assert_ne!(c.tint(key), c.danger, "{key}");
            assert!(allowed.contains(&c.tint(key)), "{key}");
        }
        let distinct: std::collections::HashSet<String> = (0..200)
            .map(|i| format!("{:?}", c.tint(&format!("/repo/{i}"))))
            .collect();
        assert_eq!(distinct.len(), 5, "every derived project color is reached");
    }

    #[test]
    fn a_theme_project_list_is_used_and_capped_at_six() {
        let red = sh1ft_config::Rgb(255, 0, 0);
        let blue = sh1ft_config::Rgb(0, 0, 255);
        let two = UiColors {
            projects: vec![red, blue],
            ..Default::default()
        };
        let c = chrome(&appearance(BLACK, WHITE), &two);
        let seen: std::collections::HashSet<String> = (0..100)
            .map(|i| format!("{:?}", c.tint(&format!("/repo/{i}"))))
            .collect();
        assert_eq!(seen.len(), 2);
        let many: Vec<sh1ft_config::Rgb> =
            (0..9).map(|i| sh1ft_config::Rgb(i * 20, 0, 0)).collect();
        let c = chrome(
            &appearance(BLACK, WHITE),
            &UiColors {
                projects: many,
                ..Default::default()
            },
        );
        let seen: std::collections::HashSet<String> = (0..300)
            .map(|i| format!("{:?}", c.tint(&format!("/repo/{i}"))))
            .collect();
        assert_eq!(seen.len(), 6, "only the first six");
        assert!(!seen.contains(&format!("{:?}", hsla(Rgb { r: 160, g: 0, b: 0 }))));
    }

    #[test]
    fn status_colors_come_from_the_roles() {
        let c = chrome(&Appearance::default(), &UiColors::default());
        assert_eq!(c.status(Some("working")), c.accent);
        assert_eq!(c.status(Some("error")), c.danger);
        assert_eq!(c.status(Some("done")), c.success);
        assert_eq!(c.status(Some("blocked")), c.attention);
        assert_eq!(c.status(Some("idle")), c.faint);
        assert_eq!(c.status(None), c.faint);
    }

    #[test]
    fn text_on_the_accent_is_the_card() {
        let c = chrome(&Appearance::default(), &UiColors::default());
        assert_eq!(on_accent(&c), c.card);
        assert_eq!(backdrop(&c), c.window);
    }
}
