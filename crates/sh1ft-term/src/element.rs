//! Paints a terminal's cell grid: backgrounds as quads, each run of text at its own column.

use gpui::{
    App, Bounds, Element, ElementId, Entity, Font, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, Pixels, Rgba, Size, Style, TextRun, UnderlineStyle, Window, fill, font,
    point, px, relative, size,
};

use crate::view::{Selection, TerminalView};
use crate::{CursorInfo, CursorShape, Rgb, RowLine};

const FONT_FAMILY: &str = "Menlo";
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 17.;

pub(crate) fn hsla(c: Rgb) -> Hsla {
    Rgba {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: 1.,
    }
    .into()
}

fn base_font() -> Font {
    font(FONT_FAMILY)
}

/// Cell width (advance of `m`) and line height.
pub(crate) fn metrics(window: &Window) -> (Pixels, Pixels) {
    let text = window.text_system();
    let font_id = text.resolve_font(&base_font());
    let width = text
        .advance(font_id, px(FONT_SIZE), 'm')
        .map_or(px(8.), |a| a.width);
    (width, px(LINE_HEIGHT))
}

/// Columns and rows that fit in `size`: what a view of that size asks its program for. Known
/// before a view exists, so an attach can ask the core for the right size at once.
pub fn grid_for(size: Size<Pixels>, window: &Window) -> (u16, u16) {
    let (cell_w, line_h) = metrics(window);
    let cols = (size.width / cell_w).floor().max(2.) as u16;
    let rows = (size.height / line_h).floor().max(2.) as u16;
    (cols, rows)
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
    selection: Option<Selection>,
    foreground: Rgb,
    background: Rgb,
    focused: bool,
    cell: (Pixels, Pixels),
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
        let (cell_w, line_h) = metrics(window);
        let (cols, rows) = grid_for(bounds.size, window);
        self.view.update(cx, |view, cx| {
            view.origin = bounds.origin;
            view.cell = (cell_w, line_h);
            view.set_grid(
                cols,
                rows,
                f32::from(cell_w) as u32,
                f32::from(line_h) as u32,
                cx,
            );
        });
        let view = self.view.read(cx);
        Frame {
            rows: view.cache.rows().to_vec(),
            cursor: view.cursor,
            selection: view.selection,
            foreground: view.cache.foreground,
            background: view.cache.background,
            focused: view.focus.is_focused(window),
            cell: (cell_w, line_h),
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
        let origin = bounds.origin;
        let at = |col: u16, row: usize| {
            point(
                origin.x + cell_w * f32::from(col),
                origin.y + line_h * row as f32,
            )
        };
        window.paint_quad(fill(bounds, hsla(frame.background)));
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
        if let Some(selection) = frame.selection.filter(|s| s.anchor != s.head) {
            paint_selection(selection, frame, origin, window);
        }
        let font_size = px(FONT_SIZE);
        for (row, line) in frame.rows.iter().enumerate() {
            for run in &line.cells {
                if run.text.trim().is_empty() {
                    continue;
                }
                let mut run_font = base_font();
                if run.bold {
                    run_font = run_font.bold();
                }
                if run.italic {
                    run_font = run_font.italic();
                }
                let color = hsla(run.fg);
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
        if let Some(cursor) = frame.cursor.filter(|c| c.visible) {
            paint_cursor(cursor, frame, origin, window);
        }
    }
}

/// Whether a run shaped as one line still lands every glyph on its cell.
fn fits_grid(shaped: Pixels, cell_w: Pixels, cells: u16) -> bool {
    (shaped - cell_w * f32::from(cells)).abs() < px(0.5)
}

fn paint_selection(
    selection: Selection,
    frame: &Frame,
    origin: gpui::Point<Pixels>,
    window: &mut Window,
) {
    let (cell_w, line_h) = frame.cell;
    let ((start_col, start_row), (end_col, end_row)) = selection.ordered();
    let cols = frame.rows.first().map_or(0, |_| u16::MAX);
    let mut color = hsla(frame.foreground);
    color.a = 0.3;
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
    let mut color = hsla(frame.foreground);
    let (pos, dims) = match (cursor.shape, frame.focused) {
        (CursorShape::Bar, _) => (point(x, y), size(px(2.), line_h)),
        (CursorShape::Underline, _) => (point(x, y + line_h - px(2.)), size(cell_w, px(2.))),
        (CursorShape::Block, true) => {
            color.a = 0.6;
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

    use super::fits_grid;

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
}
