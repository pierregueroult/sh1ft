//! A tab's body: each pane's view at its place in the layout, and the dividers between them.

use gpui::{Context, Div, MouseButton, Stateful, div, prelude::*, px};

use crate::layout::{Dir, Rect};
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::Tab;

/// A divider being dragged: which split, and where it lies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DividerDrag {
    pub tab: u64,
    pub path: Vec<bool>,
    pub dir: Dir,
    pub split: Rect,
}

impl DividerDrag {
    /// The ratio that puts the boundary under `(x, y)`, in the center's coordinates.
    pub fn ratio_at(&self, x: f32, y: f32) -> f32 {
        match self.dir {
            Dir::Row => (x - self.split.x) / self.split.w,
            Dir::Column => (y - self.split.y) / self.split.h,
        }
    }
}

/// The width of a divider's grip; it shows as a 1 px hairline in its middle.
const GRIP: f32 = 6.;

pub(crate) fn body(
    w: &WorkspaceWindow,
    tab: &Tab,
    area: Rect,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Stateful<Div> {
    let rects = if tab.zoomed {
        vec![(tab.focused.clone(), area)]
    } else {
        tab.layout.rects(area)
    };
    let chip = w.prefix_chip();
    let panes = rects.into_iter().map(|(address, r)| {
        let content = div().size_full().children(w.view(&address).cloned());
        // While the prefix waits, the focused pane says so in its corner.
        let chip = chip.clone().filter(|_| address == tab.focused).map(|text| {
            div()
                .absolute()
                .top(px(6.))
                .right(px(8.))
                .child(theme::chip(text, c.accent))
        });
        div()
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .overflow_hidden()
            // A click in a pane gives it the focus.
            .on_any_mouse_down(cx.listener(move |w, _, window, cx| {
                if w.workspace().focused_address() != Some(address.as_str()) {
                    w.select_address(&address, window, cx);
                }
            }))
            .child(content)
            .children(chip)
    });
    let dividers = if tab.zoomed {
        Vec::new()
    } else {
        tab.layout.dividers(area)
    };
    let dividers = dividers.into_iter().enumerate().map(|(i, d)| {
        let (x, y, width, height) = match d.dir {
            Dir::Row => (d.at - GRIP / 2., d.split.y, GRIP, d.split.h),
            Dir::Column => (d.split.x, d.at - GRIP / 2., d.split.w, GRIP),
        };
        let line = match d.dir {
            Dir::Row => div().w(px(1.)).h_full(),
            Dir::Column => div().h(px(1.)).w_full(),
        };
        let drag = DividerDrag {
            tab: tab.id,
            path: d.path,
            dir: d.dir,
            split: d.split,
        };
        div()
            .id(("divider", i))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .flex()
            .items_center()
            .justify_center()
            .map(|grip| match d.dir {
                Dir::Row => grip.cursor_col_resize(),
                Dir::Column => grip.cursor_row_resize(),
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |w, _, _, cx| {
                    w.start_drag(drag.clone());
                    cx.stop_propagation();
                }),
            )
            .child(line.bg(c.hairline))
    });
    div()
        .id("panes")
        .relative()
        .flex_1()
        .min_h_0()
        .children(panes)
        .children(dividers)
}
