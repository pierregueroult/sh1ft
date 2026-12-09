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

/// A pane's card inside its layout rect: half a gap in on each side.
pub(crate) fn card(r: Rect) -> Rect {
    let half = theme::GAP / 2.;
    Rect {
        x: r.x + half,
        y: r.y + half,
        w: (r.w - theme::GAP).max(0.),
        h: (r.h - theme::GAP).max(0.),
    }
}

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
    // With more than one card on screen, the focused one says so with a soft accent edge.
    let split = rects.len() > 1;
    let mut focus_edge = c.accent;
    focus_edge.a = 0.45;
    let mut edge = c.text;
    edge.a = 0.07;
    let panes = rects.into_iter().map(|(address, r)| {
        let content = div().size_full().children(w.view(&address).cloned());
        let r = card(r);
        let focused = split && address == tab.focused;
        div()
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .rounded(px(theme::PANE_RADIUS))
            .overflow_hidden()
            // A click in a pane gives it the focus.
            .on_any_mouse_down(cx.listener(move |w, _, window, cx| {
                if w.workspace().focused_address() != Some(address.as_str()) {
                    w.select_address(&address, window, cx);
                }
            }))
            .child(content)
            // The edge sits over the terminal: under a border of its own, the desktop would show
            // through the border's ring.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(theme::PANE_RADIUS))
                    .border_1()
                    .border_color(if focused { focus_edge } else { edge }),
            )
    });
    let dividers = if tab.zoomed {
        Vec::new()
    } else {
        tab.layout.dividers(area)
    };
    let dividers = dividers.into_iter().enumerate().map(|(i, d)| {
        // The grip is the gap between the cards.
        let grip = theme::GAP;
        let (x, y, width, height) = match d.dir {
            Dir::Row => (d.at - grip / 2., d.split.y, grip, d.split.h),
            Dir::Column => (d.split.x, d.at - grip / 2., d.split.w, grip),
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
    });
    div()
        .id("panes")
        .relative()
        .flex_1()
        .min_h_0()
        .children(panes)
        .children(dividers)
}
