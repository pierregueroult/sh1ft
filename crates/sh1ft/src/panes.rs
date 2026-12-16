//! A tab's body: each pane's view at its place in the layout, and the dividers between them.

use gpui::{Context, Div, ElementId, MouseButton, Stateful, div, prelude::*, px};

use crate::diff::diff_target;
use crate::layout::{Dir, Rect};
use crate::panebar::bar_text;
use crate::sidebar::icon;
use crate::tab::Tab;
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;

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

/// Width of the focused card's ring.
const FOCUS_RING: f32 = 1.5;
/// A bar icon's size, and its button's.
const BAR_ICON: f32 = 14.;
const BAR_BUTTON: f32 = 24.;

/// What a bar's buttons show: the pane fills its task, or it is the last one in the tree.
#[derive(Debug, Clone, Copy)]
struct Buttons {
    filled: bool,
    last: bool,
}

impl Buttons {
    /// Filling needs another pane to fold away (`Workspace::toggle_zoom` does nothing on a lone
    /// pane); a filled pane can always give the room back.
    fn fill_acts(self) -> bool {
        self.filled || !self.last
    }

    /// The last pane in the tree stays there.
    fn minimize_acts(self) -> bool {
        !self.last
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

/// Where a card's terminal lies: the card under its bar.
pub(crate) fn terminal_rect(card: Rect) -> Rect {
    let bar = theme::PANE_BAR.min(card.h);
    Rect {
        y: card.y + bar,
        h: card.h - bar,
        ..card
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
    // With more than one card on screen, the focused one wears the accent ring.
    let split = rects.len() > 1;
    let last = tab.visible().len() <= 1;
    let now = crate::workspace::now_ms();
    let mut edge = c.text;
    edge.a = 0.07;
    let panes = rects.into_iter().map(|(address, r)| {
        let r = card(r);
        let focused = split && address == tab.focused;
        let bar = bar(
            w,
            &address,
            Buttons {
                filled: tab.zoomed,
                last,
            },
            now,
            c,
            cx,
        );
        let content = div().flex_1().min_h_0().children(w.leaf_view(&address));
        let ring = div()
            .absolute()
            .inset_0()
            .rounded(px(theme::PANE_RADIUS))
            .map(|mut ring| {
                let width = if focused { FOCUS_RING } else { 1. };
                let edges = &mut ring.style().border_widths;
                for side in [
                    &mut edges.top,
                    &mut edges.right,
                    &mut edges.bottom,
                    &mut edges.left,
                ] {
                    *side = Some(px(width).into());
                }
                ring
            })
            .border_color(if focused { c.accent } else { edge });
        div()
            // Named by its pane: its buttons' ids stay its own when the layout changes.
            .id(ElementId::Name(address.clone().into()))
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
            .flex()
            .flex_col()
            .rounded(px(theme::PANE_RADIUS))
            .overflow_hidden()
            // A click in a pane gives it the focus.
            .on_any_mouse_down(cx.listener(move |w, _, window, cx| {
                if w.workspace().focused_leaf() != Some(address.as_str()) {
                    w.select_address(&address, window, cx);
                }
            }))
            .child(bar)
            .child(content)
            // The ring sits over the terminal: under a border of its own, the desktop would show
            // through the border's ring.
            .child(ring)
    });
    let panes: Vec<_> = panes.collect();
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

/// A pane's bar: grip, title, muted line, then the diff's file arrows, fill, minimize, close.
fn bar(
    w: &WorkspaceWindow,
    leaf: &str,
    buttons: Buttons,
    now: u64,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Div {
    let mut text = bar_text(w.workspace(), leaf, now);
    let diff = diff_target(leaf).and_then(|t| w.diff_view(t));
    let mut counts = None;
    if let Some(view) = diff {
        let view = view.read(cx);
        text.sub = view.bar_sub();
        counts = view.bar_counts();
    }
    // A diff's lines added and removed, in their own colors after the muted line.
    let counts = counts.map(|(added, removed)| {
        div()
            .flex_none()
            .flex()
            .gap(px(6.))
            .text_size(px(theme::TEXT_XS))
            .child(div().text_color(c.added()).child(format!("+{added}")))
            .child(div().text_color(c.removed()).child(format!("-{removed}")))
    });
    let arrows = diff.is_some().then(|| {
        [("‹", false), ("›", true)].map(|(glyph, forward)| {
            let leaf = leaf.to_owned();
            bar_button(
                ("file", usize::from(forward)),
                div().text_size(px(theme::TEXT_BODY)).child(glyph),
                c,
            )
            .on_click(cx.listener(move |w, _, _, cx| w.step_diff_file(&leaf, forward, cx)))
        })
    });
    let fill_icon = if buttons.filled {
        "icons/copy.svg"
    } else {
        "icons/square.svg"
    };
    let fill = if buttons.fill_acts() {
        let leaf = leaf.to_owned();
        bar_button("fill", icon(fill_icon, BAR_ICON, c.muted), c)
            .on_click(cx.listener(move |w, _, window, cx| w.fill_leaf(&leaf, window, cx)))
    } else {
        inert_button("fill", fill_icon, c)
    };
    let minimize = if buttons.minimize_acts() {
        let leaf = leaf.to_owned();
        bar_button("minimize", icon("icons/minus.svg", BAR_ICON, c.muted), c)
            .on_click(cx.listener(move |w, _, window, cx| w.minimize_leaf(&leaf, window, cx)))
    } else {
        inert_button("minimize", "icons/minus.svg", c)
    };
    let close = {
        let leaf = leaf.to_owned();
        bar_button("close", icon("icons/x.svg", BAR_ICON, c.muted), c)
            .on_click(cx.listener(move |w, _, window, cx| w.close_from_bar(&leaf, window, cx)))
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(theme::PANE_BAR))
        .gap(px(6.))
        .pl(px(8.))
        .pr(px(4.))
        .bg(c.glass)
        .border_b_1()
        .border_color(c.hairline)
        .text_size(px(theme::TEXT_BODY))
        .child(icon("icons/grip-vertical.svg", BAR_ICON, c.muted))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_color(c.text)
                .child(text.title),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(text.sub),
        )
        .children(counts)
        .children(arrows.into_iter().flatten())
        .child(fill)
        .child(minimize)
        .child(close)
}

/// A bar button that cannot act here: its icon dimmed, no pointer, no handler.
fn inert_button(id: &'static str, name: &'static str, c: &Chrome) -> Stateful<Div> {
    let mut dim = c.muted;
    dim.a *= 0.4;
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(BAR_BUTTON))
        .child(icon(name, BAR_ICON, dim))
}

/// A square button of the bar, lit under the pointer.
fn bar_button(id: impl Into<ElementId>, content: impl IntoElement, c: &Chrome) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(BAR_BUTTON))
        .rounded(px(theme::CHIP_RADIUS))
        .text_color(c.muted)
        .hover(|b| b.bg(c.hover))
        .cursor_pointer()
        // The card's own mouse down would focus first: the button acts on its pane by name.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lone_pane_can_neither_fill_nor_minimize() {
        let lone = Buttons {
            filled: false,
            last: true,
        };
        assert!(!lone.fill_acts() && !lone.minimize_acts());
        let split = Buttons {
            filled: false,
            last: false,
        };
        assert!(split.fill_acts() && split.minimize_acts());
    }

    #[test]
    fn the_terminal_lies_under_the_bar() {
        let card = Rect {
            x: 4.,
            y: 4.,
            w: 400.,
            h: 300.,
        };
        assert_eq!(
            terminal_rect(card),
            Rect {
                x: 4.,
                y: 4. + theme::PANE_BAR,
                w: 400.,
                h: 300. - theme::PANE_BAR,
            }
        );
        let tiny = Rect { h: 10., ..card };
        assert_eq!(terminal_rect(tiny).h, 0.);
    }
}
