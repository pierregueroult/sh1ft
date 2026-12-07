//! A snapshot of the visible rows, rebuilt only where libghostty-vt says a row changed.

use libghostty_vt::render::{CellIteration, CursorVisualStyle, Dirty};
use libghostty_vt::screen::CellWide;
use libghostty_vt::style::{RgbColor, Underline};

use crate::TerminalModel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl From<RgbColor> for Rgb {
    fn from(c: RgbColor) -> Rgb {
        Rgb {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

/// Consecutive cells drawn alike. A wide character is a run of its own, `width` 2.
#[derive(Debug, Clone, PartialEq)]
pub struct CellRun {
    pub col: u16,
    /// Cells covered.
    pub width: u16,
    pub text: String,
    /// Byte offset in `text` where each cell starts: a cell may hold several code points.
    pub(crate) starts: Vec<usize>,
    pub fg: Rgb,
    /// None: the terminal's default background.
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl CellRun {
    /// Each cell's column and text; a wide character is one cell at the run's column.
    pub fn cells(&self) -> impl Iterator<Item = (u16, &str)> {
        let ends = self.starts.iter().skip(1).copied().chain([self.text.len()]);
        self.starts
            .iter()
            .zip(ends)
            .enumerate()
            .map(|(i, (&start, end))| (self.col + i as u16, &self.text[start..end]))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowLine {
    pub cells: Vec<CellRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    BlockHollow,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorInfo {
    pub col: u16,
    pub row: u16,
    pub shape: CursorShape,
    pub visible: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct RowUpdate {
    /// Every row was rebuilt (size or global state changed).
    pub full: bool,
    /// Rows rebuilt, when not `full`.
    pub dirty: Vec<usize>,
    pub cursor: Option<CursorInfo>,
}

#[derive(Default)]
pub struct RowCache {
    rows: Vec<RowLine>,
    /// Default colors of the last snapshot.
    pub foreground: Rgb,
    pub background: Rgb,
}

impl RowCache {
    pub fn rows(&self) -> &[RowLine] {
        &self.rows
    }

    /// Takes the model's changes since the last call.
    pub fn update(&mut self, model: &mut TerminalModel) -> RowUpdate {
        let TerminalModel {
            terminal,
            render,
            rows,
            cells,
            ..
        } = model;
        let Ok(snapshot) = render.update(terminal) else {
            return RowUpdate::default();
        };
        let height = usize::from(snapshot.rows().unwrap_or(0));
        let dirty = snapshot.dirty().unwrap_or(Dirty::Full);
        let mut update = RowUpdate {
            full: dirty == Dirty::Full || self.rows.len() != height,
            ..RowUpdate::default()
        };
        if let Ok(colors) = snapshot.colors() {
            self.foreground = colors.foreground.into();
            self.background = colors.background.into();
        }
        self.rows.resize_with(height, RowLine::default);
        if dirty != Dirty::Clean || update.full {
            let Ok(mut row_iter) = rows.update(&snapshot) else {
                return update;
            };
            let mut index = 0;
            while let Some(row) = row_iter.next() {
                if update.full || row.dirty().unwrap_or(true) {
                    if let Ok(mut cell_iter) = cells.update(row) {
                        self.rows[index] =
                            build_row(&mut cell_iter, self.foreground, self.background);
                    }
                    if !update.full {
                        update.dirty.push(index);
                    }
                    let _ = row.set_dirty(false);
                }
                index += 1;
            }
            let _ = snapshot.set_dirty(Dirty::Clean);
        }
        update.cursor = cursor(&snapshot);
        update
    }
}

fn cursor(snapshot: &libghostty_vt::render::Snapshot<'_, '_>) -> Option<CursorInfo> {
    let at = snapshot.cursor_viewport().ok().flatten()?;
    let shape = match snapshot.cursor_visual_style().ok()? {
        CursorVisualStyle::Bar => CursorShape::Bar,
        CursorVisualStyle::Underline => CursorShape::Underline,
        CursorVisualStyle::BlockHollow => CursorShape::BlockHollow,
        _ => CursorShape::Block,
    };
    let visible = snapshot.cursor_visible().unwrap_or(true);
    Some(CursorInfo {
        col: at.x,
        row: at.y,
        shape,
        visible,
    })
}

/// One cell's look, resolved: inverse applied, default foreground filled in.
#[derive(PartialEq)]
struct Look {
    fg: Rgb,
    bg: Option<Rgb>,
    bold: bool,
    italic: bool,
    underline: bool,
}

fn build_row(cells: &mut CellIteration<'_, '_>, default_fg: Rgb, default_bg: Rgb) -> RowLine {
    let mut line = RowLine::default();
    let mut text = String::new();
    let mut col: u16 = 0;
    // Whether the last run may still grow with the next cell.
    let mut open = false;
    while let Some(cell) = cells.next() {
        let here = col;
        col += 1;
        let wide = cell
            .raw_cell()
            .and_then(|c| c.wide())
            .unwrap_or(CellWide::Narrow);
        if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
            continue;
        }
        let look = look(cell, default_fg, default_bg);
        let empty = cell.graphemes_len().unwrap_or(0) == 0;
        if empty && look.bg.is_none() {
            open = false;
            continue;
        }
        text.clear();
        if empty {
            text.push(' ');
        } else if cell.graphemes_utf8(&mut text).is_err() {
            open = false;
            continue;
        }
        let width = if wide == CellWide::Wide { 2 } else { 1 };
        let last = line
            .cells
            .last_mut()
            .filter(|run| open && width == 1 && run.col + run.width == here);
        match last {
            Some(run) if same_look(run, &look) => {
                run.starts.push(run.text.len());
                run.text.push_str(&text);
                run.width += 1;
            }
            _ => line.cells.push(CellRun {
                col: here,
                width,
                text: text.clone(),
                starts: vec![0],
                fg: look.fg,
                bg: look.bg,
                bold: look.bold,
                italic: look.italic,
                underline: look.underline,
            }),
        }
        // A wide character closes its run.
        open = width == 1;
    }
    line
}

fn look(cell: &CellIteration<'_, '_>, default_fg: Rgb, default_bg: Rgb) -> Look {
    let mut fg = cell.fg_color().ok().flatten().map(Rgb::from);
    let mut bg = cell.bg_color().ok().flatten().map(Rgb::from);
    let (mut bold, mut italic, mut underline) = (false, false, false);
    if cell.has_styling().unwrap_or(false)
        && let Ok(style) = cell.style()
    {
        bold = style.bold;
        italic = style.italic;
        underline = style.underline != Underline::None;
        if style.inverse {
            // Swapped colors need concrete values: defaults are filled in before the swap.
            let new_bg = Some(fg.unwrap_or(default_fg));
            fg = Some(bg.unwrap_or(default_bg));
            bg = new_bg;
        }
    }
    Look {
        fg: fg.unwrap_or(default_fg),
        bg,
        bold,
        italic,
        underline,
    }
}

fn same_look(run: &CellRun, look: &Look) -> bool {
    run.fg == look.fg
        && run.bg == look.bg
        && run.bold == look.bold
        && run.italic == look.italic
        && run.underline == look.underline
}
