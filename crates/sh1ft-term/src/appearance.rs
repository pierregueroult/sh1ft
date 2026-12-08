//! How terminals look: font, colors, cursor, padding. A GPUI global; every view follows it.

use gpui::{Global, SharedString};

use crate::{CursorShape, Rgb};

#[derive(Debug, Clone, PartialEq)]
pub struct Appearance {
    pub font_family: SharedString,
    pub font_size: f32,
    pub line_height: f32,
    /// Horizontal and vertical space around the grid, in points.
    pub padding: (f32, f32),
    pub background: Rgb,
    pub foreground: Rgb,
    /// None: the foreground.
    pub cursor: Option<Rgb>,
    pub selection_bg: Rgb,
    /// None: keep each cell's color.
    pub selection_fg: Option<Rgb>,
    pub palette: [Rgb; 256],
    pub cursor_style: CursorShape,
    pub cursor_blink: bool,
    pub cursor_opacity: f32,
    /// Alpha of the default background; cells with their own background stay opaque.
    pub background_opacity: f32,
}

impl Global for Appearance {}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

/// xterm's 256 colors: 16 named, the 6x6x6 cube, 24 grays.
pub fn xterm_palette() -> [Rgb; 256] {
    const NAMED: [u32; 16] = [
        0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
        0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    let mut palette = [Rgb::default(); 256];
    for (slot, hex) in palette.iter_mut().zip(NAMED) {
        *slot = rgb(hex);
    }
    let level = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
    for i in 0..216 {
        palette[16 + i] = Rgb {
            r: level(i / 36),
            g: level(i / 6 % 6),
            b: level(i % 6),
        };
    }
    for i in 0..24 {
        let v = (8 + i * 10) as u8;
        palette[232 + i] = Rgb { r: v, g: v, b: v };
    }
    palette
}

impl Default for Appearance {
    /// Menlo 13 on a calm dark background: the look before any config is read.
    fn default() -> Appearance {
        Appearance {
            font_family: "Menlo".into(),
            font_size: 13.,
            line_height: 17.,
            padding: (0., 0.),
            background: rgb(0x16181d),
            foreground: rgb(0xd7dae0),
            cursor: None,
            selection_bg: rgb(0x2c3340),
            selection_fg: None,
            palette: xterm_palette(),
            cursor_style: CursorShape::Block,
            cursor_blink: false,
            cursor_opacity: 1.,
            background_opacity: 1.,
        }
    }
}
