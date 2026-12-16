//! The chrome around the terminals: one set of tokens, colors derived from the terminal theme so
//! the chrome belongs to the terminal.

use std::time::Duration;

use gpui::{App, Div, Hsla, IntoElement, ParentElement, Rgba, SharedString, Styled, div, px};
use sh1ft_term::{Appearance, Rgb};

/// Corner radius of controls and rows.
pub const RADIUS: f32 = 8.;
/// Corner radius of chips.
pub const CHIP_RADIUS: f32 = 6.;
/// Smallest text.
pub const TEXT_XS: f32 = 11.;
/// Body text.
pub const TEXT_BODY: f32 = 13.;
/// Inset of the sidebar's content from its edges.
pub const SIDEBAR_INSET: f32 = 8.;
/// Inset of a row's content.
pub const ROW_INSET: f32 = 10.;
/// The space around the sidebar and the terminals, and between terminals: the window's own
/// translucency shows through it.
pub const GAP: f32 = 8.;
/// Corner radius of a terminal card (shadcn's `rounded-xl` on the inset content).
pub const PANE_RADIUS: f32 = 12.;
/// The band at the top of the sidebar that holds the traffic lights; the window drags from the
/// native titlebar over it.
pub const TRAFFIC_BAND: f32 = 40.;
/// Where macOS draws the traffic lights, in the sidebar's top left corner.
pub const TRAFFIC_LIGHTS: (f32, f32) = (16., 17.);

/// Overlays come and go in this long, eased by [`ease`].
pub const OVERLAY_MS: Duration = Duration::from_millis(120);
/// One step of the working dot's pulse: a few repaints a second, not an animation frame each
/// time, so an agent working for hours costs next to nothing.
pub const PULSE_STEP: Duration = Duration::from_millis(300);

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

/// The chrome's colors for one terminal appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    /// The terminal background, at the glass alpha: what panels sit on.
    pub glass: Hsla,
    pub surface: Hsla,
    pub hairline: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    /// A folder's card in the sidebar, and a selected row on it.
    pub card: Hsla,
    pub card_selected: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub glass_alpha: f32,
    palette: [Hsla; 9],
}

impl Chrome {
    /// A status dot's color: idle 8, working 4, done 2, blocked 3, error 1 of the palette.
    pub fn status(&self, state: Option<&str>) -> Hsla {
        match state {
            Some("working") => self.palette[4],
            Some("done") => self.palette[2],
            Some("blocked") => self.palette[3],
            Some("error") => self.palette[1],
            _ => self.palette[8],
        }
    }
}

impl Chrome {
    /// An added line in a diff: the palette's green.
    pub fn added(&self) -> Hsla {
        self.palette[2]
    }

    /// A removed line in a diff: the palette's red.
    pub fn removed(&self) -> Hsla {
        self.palette[1]
    }

    /// A folder's own color, the same for the same key on every launch: one of the palette's
    /// green, yellow, blue, magenta and cyan (red reads as an error).
    pub fn tint(&self, key: &str) -> Hsla {
        // FNV-1a: stable across runs, unlike the std hasher.
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let slots = [2, 3, 4, 5, 6];
        self.palette[slots[(hash % slots.len() as u64) as usize]]
    }
}

/// The spec's mixes of the foreground into the background.
pub fn chrome(a: &Appearance) -> Chrome {
    let (bg, fg) = (a.background, a.foreground);
    let mut glass = hsla(bg);
    glass.a = a.background_opacity;
    let mut muted = hsla(fg);
    muted.a = 0.55;
    let mut palette = [Hsla::default(); 9];
    for (slot, color) in palette.iter_mut().zip(a.palette) {
        *slot = hsla(color);
    }
    Chrome {
        glass,
        surface: hsla(mix(bg, fg, 0.04)),
        hairline: hsla(mix(bg, fg, 0.08)),
        hover: hsla(mix(bg, fg, 0.06)),
        selected: hsla(mix(bg, fg, 0.10)),
        card: hsla(mix(bg, fg, 0.09)),
        card_selected: hsla(mix(bg, fg, 0.17)),
        text: hsla(fg),
        muted,
        accent: hsla(a.palette[4]),
        glass_alpha: a.background_opacity,
        palette,
    }
}

/// The chrome for the appearance in force.
pub fn current(cx: &App) -> Chrome {
    chrome(&cx.try_global::<Appearance>().cloned().unwrap_or_default())
}

/// The window's own color, under the sidebar and around the terminals (shadcn's
/// `bg-sidebar`): solid, so only the terminals show the desktop through.
pub fn backdrop(c: &Chrome) -> Hsla {
    c.surface
}

/// Text on the accent: the terminal background made opaque, whatever the glass alpha
/// (`Hsla::opacity` scales the alpha, it never raises it).
pub fn on_accent(c: &Chrome) -> Hsla {
    c.glass.alpha(1.)
}

/// A floating panel: glass, radius, hairline. No shadow: sh1ft draws none.
pub fn overlay(c: &Chrome) -> Div {
    let mut fill = c.surface;
    fill.a = c.glass_alpha.max(0.92);
    div()
        .bg(fill)
        .rounded(px(RADIUS))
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

#[cfg(test)]
mod tests {
    use super::*;
    use sh1ft_term::{Appearance, Rgb};

    fn appearance(bg: Rgb, fg: Rgb) -> Appearance {
        Appearance {
            background: bg,
            foreground: fg,
            ..Appearance::default()
        }
    }

    const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
    const WHITE: Rgb = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };

    #[test]
    fn chrome_mixes_follow_the_spec() {
        let c = chrome(&appearance(BLACK, WHITE));
        assert!((c.surface.l - 0.04).abs() < 0.005, "{:?}", c.surface);
        assert!((c.hairline.l - 0.08).abs() < 0.005);
        assert!((c.hover.l - 0.06).abs() < 0.005);
        assert!((c.selected.l - 0.10).abs() < 0.005);
        assert!((c.muted.a - 0.55).abs() < 0.001);
        assert!((c.text.l - 1.).abs() < 0.001);
    }

    #[test]
    fn light_theme_mixes_toward_dark() {
        let c = chrome(&appearance(WHITE, BLACK));
        assert!((c.surface.l - 0.96).abs() < 0.005, "{:?}", c.surface);
    }

    #[test]
    fn glass_follows_the_background_opacity() {
        let mut a = appearance(BLACK, WHITE);
        a.background_opacity = 0.75;
        assert_eq!(chrome(&a).glass_alpha, 0.75);
    }

    #[test]
    fn text_on_the_accent_stays_opaque_on_clear_glass() {
        let mut a = appearance(BLACK, WHITE);
        a.background_opacity = 0.2;
        assert_eq!(on_accent(&chrome(&a)).a, 1.);
    }

    #[test]
    fn a_folder_keeps_its_tint_and_never_takes_red() {
        let c = chrome(&appearance(BLACK, WHITE));
        let red = c.palette[1];
        for key in [
            "/a",
            "/b/c",
            "/Users/me/code/sh1ft",
            "",
            "/tmp/one",
            "/tmp/two",
        ] {
            assert_eq!(c.tint(key), c.tint(key));
            assert_ne!(c.tint(key), red, "{key}");
        }
        let distinct: std::collections::HashSet<String> = (0..50)
            .map(|i| format!("{:?}", c.tint(&format!("/repo/{i}"))))
            .collect();
        assert!(distinct.len() > 1);
    }

    #[test]
    fn status_colors_come_from_the_palette() {
        let a = Appearance::default();
        let c = chrome(&a);
        assert_eq!(c.status(Some("working")), hsla(a.palette[4]));
        assert_eq!(c.status(Some("error")), hsla(a.palette[1]));
        assert_eq!(c.status(Some("done")), hsla(a.palette[2]));
        assert_eq!(c.status(Some("blocked")), hsla(a.palette[3]));
        assert_eq!(c.status(Some("idle")), hsla(a.palette[8]));
    }
}
