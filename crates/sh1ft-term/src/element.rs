//! Paints a terminal's cell grid: backgrounds as quads, each run of text at its own column.

use gpui::{
    App, Bounds, Element, ElementId, Entity, Font, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, Pixels, Rgba, Size, Style, TextRun, UnderlineStyle, Window, fill, font,
    point, px, relative, size,
};

use crate::view::{CellSpan, TerminalView};
use crate::{Appearance, CursorInfo, CursorShape, Rgb, RowLine};

pub(crate) fn hsla(c: Rgb) -> Hsla {
    Rgba {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: 1.,
    }
    .into()
}

/// Text of a pane that does not have the focus, beside one that does.
const DIM_ALPHA: f32 = 0.8;

pub(crate) fn dim(mut color: Hsla, dimmed: bool) -> Hsla {
    if dimmed {
        color.a *= DIM_ALPHA;
    }
    color
}

/// The appearance in force: the global when the app set one.
pub(crate) fn appearance(cx: &App) -> Appearance {
    cx.try_global::<Appearance>().cloned().unwrap_or_default()
}

fn base_font(a: &Appearance) -> Font {
    font(a.font_family.clone())
}

/// Cell width (advance of `m`) and line height.
pub(crate) fn metrics(window: &Window, cx: &App) -> (Pixels, Pixels) {
    let a = appearance(cx);
    let text = window.text_system();
    let font_id = text.resolve_font(&base_font(&a));
    let width = text
        .advance(font_id, px(a.font_size), 'm')
        .map_or(px(8.), |a| a.width);
    (width, px(a.line_height))
}

/// Cell width and line height in force: what a grid is counted in.
pub fn cell_size(window: &Window, cx: &App) -> (Pixels, Pixels) {
    metrics(window, cx)
}

/// Columns and rows of `cell` size that fit in `size` once `padding` is taken on each side.
pub fn grid_in(size: Size<Pixels>, cell: (Pixels, Pixels), padding: (f32, f32)) -> (u16, u16) {
    let width = size.width - px(padding.0 * 2.);
    let height = size.height - px(padding.1 * 2.);
    let cols = (width / cell.0).floor().max(2.) as u16;
    let rows = (height / cell.1).floor().max(2.) as u16;
    (cols, rows)
}

/// Columns and rows that fit in `size`: what a view of that size asks its program for. Known
/// before a view exists, so an attach can ask the core for the right size at once.
pub fn grid_for(size: Size<Pixels>, window: &Window, cx: &App) -> (u16, u16) {
    grid_in(size, metrics(window, cx), appearance(cx).padding)
}

pub struct TerminalElement {
    view: Entity<TerminalView>,
}

impl TerminalElement {
    pub fn new(view: Entity<TerminalView>) -> TerminalElement {
        TerminalElement { view }
    }
}

/// What one frame paints, copied out of the view so painting can borrow the window.
pub struct Frame {
    rows: Vec<RowLine>,
    cursor: Option<CursorInfo>,
    selection: Option<CellSpan>,
    link: Option<(u16, u16, u16)>,
    copy_cursor: Option<(u16, u16)>,
    /// Search matches on screen: row, first and last column, the current one.
    matches: Vec<(u16, u16, u16, bool)>,
    foreground: Rgb,
    background: Rgb,
    focused: bool,
    dimmed: bool,
    corner_radius: f32,
    /// The cursor is in the visible half of its blink.
    blink_on: bool,
    cell: (Pixels, Pixels),
    appearance: Appearance,
}

impl IntoElement for TerminalElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Frame;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Frame {
        let appearance = appearance(cx);
        let (cell_w, line_h) = metrics(window, cx);
        let (cols, rows) = grid_in(bounds.size, (cell_w, line_h), appearance.padding);
        let focused = self.view.read(cx).focus.is_focused(window) && window.is_window_active();
        self.view.update(cx, |view, cx| {
            view.origin = grid_origin(bounds, &appearance);
            view.cell = (cell_w, line_h);
            view.set_grid(
                cols,
                rows,
                f32::from(cell_w) as u32,
                f32::from(line_h) as u32,
                cx,
            );
            view.set_blinking(focused && appearance.cursor_blink, cx);
        });
        let view = self.view.read(cx);
        Frame {
            rows: view.cache.rows().to_vec(),
            cursor: view.cursor,
            selection: view.visible_selection(),
            link: view.link,
            copy_cursor: view.copy_cursor_cell(),
            matches: view.match_cells(),
            foreground: view.cache.foreground,
            background: view.cache.background,
            focused: view.focus.is_focused(window),
            dimmed: view.dimmed,
            corner_radius: view.corner_radius,
            blink_on: view.blink_on,
            cell: (cell_w, line_h),
            appearance,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        frame: &mut Frame,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (cell_w, line_h) = frame.cell;
        let origin = grid_origin(bounds, &frame.appearance);
        let at = |col: u16, row: usize| {
            point(
                origin.x + cell_w * f32::from(col),
                origin.y + line_h * row as f32,
            )
        };
        let mut background = hsla(frame.background);
        background.a = frame.appearance.background_opacity;
        // The top edge meets the pane's bar: only the bottom corners round.
        let radius = px(frame.corner_radius);
        let corners = gpui::Corners {
            top_left: px(0.),
            top_right: px(0.),
            bottom_right: radius,
            bottom_left: radius,
        };
        window.paint_quad(fill(bounds, background).corner_radii(corners));
        for (row, line) in frame.rows.iter().enumerate() {
            for run in &line.cells {
                if let Some(bg) = run.bg {
                    window.paint_quad(fill(
                        Bounds::new(
                            at(run.col, row),
                            size(cell_w * f32::from(run.width), line_h),
                        ),
                        hsla(bg),
                    ));
                }
            }
        }
        if let Some(selection) = frame.selection {
            paint_selection(selection, frame, origin, window);
        }
        if let Some(link) = frame.link {
            paint_link(link, frame, origin, window);
        }
        paint_matches(frame, origin, window);
        if let Some((col, row)) = frame.copy_cursor {
            let (cell_w, line_h) = frame.cell;
            let x = origin.x + cell_w * f32::from(col);
            let y = origin.y + line_h * f32::from(row);
            let bounds = Bounds::new(point(x, y), size(cell_w, line_h));
            let color = hsla(frame.appearance.cursor.unwrap_or(frame.foreground));
            window.paint_quad(gpui::outline(bounds, color, gpui::BorderStyle::Solid));
        }
        let font_size = px(frame.appearance.font_size);
        for (row, line) in frame.rows.iter().enumerate() {
            for run in &line.cells {
                if run.text.trim().is_empty() {
                    continue;
                }
                let mut run_font = base_font(&frame.appearance);
                if run.bold {
                    run_font = run_font.bold();
                }
                if run.italic {
                    run_font = run_font.italic();
                }
                let color = dim(hsla(run.fg), frame.dimmed);
                let style = |len| TextRun {
                    len,
                    font: run_font.clone(),
                    color,
                    background_color: None,
                    underline: run.underline.then_some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                let shape = |text: &str, window: &mut Window| {
                    window.text_system().shape_line(
                        text.to_owned().into(),
                        font_size,
                        &[style(text.len())],
                        None,
                    )
                };
                let shaped = shape(&run.text, window);
                if run.starts.len() == 1 || fits_grid(shaped.width, cell_w, run.width) {
                    let _ = shaped.paint(at(run.col, row), line_h, window, cx);
                    continue;
                }
                // A glyph from a fallback font has its own advance: pin each cell to the grid.
                for (col, text) in run.cells() {
                    if !text.trim().is_empty() {
                        let _ = shape(text, window).paint(at(col, row), line_h, window, cx);
                    }
                }
            }
        }
        let blink_off = frame.focused && frame.appearance.cursor_blink && !frame.blink_on;
        if let Some(cursor) = frame.cursor.filter(|c| c.visible && !blink_off) {
            paint_cursor(cursor, frame, origin, window);
        }
    }
}

/// Where cell (0, 0) starts: the bounds' origin moved in by the padding.
fn grid_origin(bounds: Bounds<Pixels>, a: &Appearance) -> gpui::Point<Pixels> {
    point(
        bounds.origin.x + px(a.padding.0),
        bounds.origin.y + px(a.padding.1),
    )
}

/// Whether a run shaped as one line still lands every glyph on its cell.
fn fits_grid(shaped: Pixels, cell_w: Pixels, cells: u16) -> bool {
    (shaped - cell_w * f32::from(cells)).abs() < px(0.5)
}

/// Search matches: the selection color, lighter for all but the current one.
fn paint_matches(frame: &Frame, origin: gpui::Point<Pixels>, window: &mut Window) {
    let (cell_w, line_h) = frame.cell;
    for &(row, start, end, current) in &frame.matches {
        let mut color = hsla(frame.appearance.selection_bg);
        color.a = if current { 1. } else { 0.4 };
        let x = origin.x + cell_w * f32::from(start);
        let y = origin.y + line_h * f32::from(row);
        let width = cell_w * f32::from(end.saturating_sub(start) + 1);
        window.paint_quad(fill(Bounds::new(point(x, y), size(width, line_h)), color));
    }
}

/// The link under the pointer while cmd is held: underlined in the text color.
fn paint_link(
    (row, start, end): (u16, u16, u16),
    frame: &Frame,
    origin: gpui::Point<Pixels>,
    window: &mut Window,
) {
    let (cell_w, line_h) = frame.cell;
    let x = origin.x + cell_w * f32::from(start);
    let y = origin.y + line_h * f32::from(row + 1) - px(1.);
    let width = cell_w * f32::from(end.saturating_sub(start) + 1);
    let color = hsla(frame.foreground);
    window.paint_quad(fill(Bounds::new(point(x, y), size(width, px(1.))), color));
}

fn paint_selection(
    selection: CellSpan,
    frame: &Frame,
    origin: gpui::Point<Pixels>,
    window: &mut Window,
) {
    let (cell_w, line_h) = frame.cell;
    let ((start_col, start_row), (end_col, end_row)) = selection.ordered();
    let cols = frame.rows.first().map_or(0, |_| u16::MAX);
    let color = hsla(frame.appearance.selection_bg);
    for row in start_row..=end_row {
        let from = if row == start_row { start_col } else { 0 };
        let to = if row == end_row {
            end_col
        } else {
            cols.min(1000)
        };
        let x = origin.x + cell_w * f32::from(from);
        let y = origin.y + line_h * f32::from(row);
        let width = cell_w * f32::from(to.saturating_sub(from) + 1);
        window.paint_quad(fill(Bounds::new(point(x, y), size(width, line_h)), color));
    }
}

fn paint_cursor(
    cursor: CursorInfo,
    frame: &Frame,
    origin: gpui::Point<Pixels>,
    window: &mut Window,
) {
    let (cell_w, line_h) = frame.cell;
    let x = origin.x + cell_w * f32::from(cursor.col);
    let y = origin.y + line_h * f32::from(cursor.row);
    let mut color = hsla(frame.appearance.cursor.unwrap_or(frame.foreground));
    color.a = frame.appearance.cursor_opacity;
    let (pos, dims) = match (cursor.shape, frame.focused) {
        (CursorShape::Bar, _) => (point(x, y), size(px(2.), line_h)),
        (CursorShape::Underline, _) => (point(x, y + line_h - px(2.)), size(cell_w, px(2.))),
        (CursorShape::Block, true) => {
            color.a *= 0.6;
            (point(x, y), size(cell_w, line_h))
        }
        // Unfocused or hollow: an outline.
        (CursorShape::Block | CursorShape::BlockHollow, _) => {
            let bounds = Bounds::new(point(x, y), size(cell_w, line_h));
            window.paint_quad(gpui::outline(bounds, color, gpui::BorderStyle::Solid));
            return;
        }
    };
    window.paint_quad(fill(Bounds::new(pos, dims), color));
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::{dim, fits_grid, hsla};
    use crate::Rgb;

    #[test]
    fn a_fallback_advance_leaves_the_grid() {
        assert!(fits_grid(px(80.), px(8.), 10));
        assert!(
            fits_grid(px(80.3), px(8.), 10),
            "sub-pixel rounding stays on the grid"
        );
        assert!(
            !fits_grid(px(84.), px(8.), 10),
            "one wider glyph shifts the rest"
        );
        assert!(!fits_grid(px(76.), px(8.), 10));
    }

    #[test]
    fn dimmed_text_keeps_its_color_at_80_percent() {
        let red = hsla(Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(dim(red, false), red);
        let dimmed = dim(red, true);
        assert_eq!((dimmed.h, dimmed.s, dimmed.l), (red.h, red.s, red.l));
        assert!((dimmed.a - 0.8).abs() < 1e-6);
    }
}
