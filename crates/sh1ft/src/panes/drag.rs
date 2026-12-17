//! Dragging a pane by its bar onto another pane of its task: where it would go, and the ghost
//! that follows the pointer.

use gpui::{BoxShadow, Context, Pixels, Point, SharedString, Window, div, point, prelude::*, px};

use crate::layout::{Direction, Rect};
use crate::sidebar::icon;
use crate::theme::{self, Chrome};

/// A pane on its way somewhere else in its task: GPUI carries it from its bar to the drop.
#[derive(Clone)]
pub(crate) struct PaneDrag {
    pub leaf: String,
    pub tab: u64,
}

/// A task dragged from its sidebar row: its focused pane goes into the split.
#[derive(Clone)]
pub(crate) struct RowDrag {
    pub task: u64,
}

/// What follows the pointer while a pane is dragged: a small pill of its bar.
pub(crate) struct Ghost {
    pub icon: &'static str,
    pub title: SharedString,
    /// Where the pointer held the bar: GPUI draws this view there, the pill goes by the pointer.
    pub at: Point<Pixels>,
    pub c: Chrome,
}

/// How far right of and below the pointer the ghost sits.
const GHOST_OFFSET: f32 = 10.;
/// The ghost's widest: a long title ends in an ellipsis.
const GHOST_MAX: f32 = 240.;

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = self.c;
        div()
            .pl(self.at.x + px(GHOST_OFFSET))
            .pt(self.at.y + px(GHOST_OFFSET))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .max_w(px(GHOST_MAX))
                    .h(px(theme::PANE_BAR))
                    .px(px(10.))
                    .rounded(px(theme::PANE_RADIUS))
                    .bg(c.raised)
                    .border_1()
                    .border_color(c.hairline)
                    .shadow(vec![BoxShadow {
                        color: c.shadow,
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(12.),
                        spread_radius: px(0.),
                    }])
                    .text_size(px(theme::TEXT_SM))
                    .text_color(c.text)
                    .child(icon(self.icon, 14., c.muted))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.title.clone()),
                    ),
            )
    }
}

/// The pane under `(x, y)` among `rects` (layout rects, in the panes area's coordinates) and
/// the zone the point falls in on its card; never `source` itself.
pub(crate) fn target(
    rects: &[(String, Rect)],
    source: &str,
    x: f32,
    y: f32,
    swap: bool,
) -> Option<(String, Zone)> {
    rects.iter().find_map(|(leaf, r)| {
        let card = super::card(*r);
        let inside = x >= card.x && x < card.x + card.w && y >= card.y && y < card.y + card.h;
        (inside && leaf != source).then(|| (leaf.clone(), zone(card, x, y, swap)))
    })
}

/// A card's layout rect back from the card: the gap it was inset by on every side.
pub(crate) fn uncard(card: Rect) -> Rect {
    let half = theme::GAP / 2.;
    Rect {
        x: card.x - half,
        y: card.y - half,
        w: card.w + theme::GAP,
        h: card.h + theme::GAP,
    }
}

/// Where a dragged pane goes on the pane under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Zone {
    /// Beside it, on that side, the two halving its room.
    Side(Direction),
    /// In its place, the two exchanged.
    Swap,
}

/// The zone of the point `(x, y)` on `card`. With `swap`, the middle third of both axes swaps;
/// elsewhere the card is cut by its diagonals and the side nearest the point wins.
pub(crate) fn zone(card: Rect, x: f32, y: f32, swap: bool) -> Zone {
    let dx = (x - (card.x + card.w / 2.)) / card.w.max(1.);
    let dy = (y - (card.y + card.h / 2.)) / card.h.max(1.);
    if swap && dx.abs() < 1. / 6. && dy.abs() < 1. / 6. {
        return Zone::Swap;
    }
    Zone::Side(match (dx.abs() >= dy.abs(), dx < 0., dy < 0.) {
        (true, true, _) => Direction::Left,
        (true, false, _) => Direction::Right,
        (false, _, true) => Direction::Up,
        (false, _, false) => Direction::Down,
    })
}

/// The room the dragged pane would take: the whole card for a swap, its half on that side
/// otherwise.
pub(crate) fn preview(card: Rect, zone: Zone) -> Rect {
    let Rect { x, y, w, h } = card;
    match zone {
        Zone::Swap => card,
        Zone::Side(Direction::Left) => Rect { w: w / 2., ..card },
        Zone::Side(Direction::Right) => Rect {
            x: x + w / 2.,
            w: w / 2.,
            ..card
        },
        Zone::Side(Direction::Up) => Rect { h: h / 2., ..card },
        Zone::Side(Direction::Down) => Rect {
            y: y + h / 2.,
            h: h / 2.,
            ..card
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: Rect = Rect {
        x: 100.,
        y: 50.,
        w: 600.,
        h: 300.,
    };

    #[test]
    fn the_center_third_swaps() {
        assert_eq!(zone(CARD, 400., 200., true), Zone::Swap);
        assert_eq!(zone(CARD, 301., 151., true), Zone::Swap);
        assert_eq!(zone(CARD, 499., 249., true), Zone::Swap);
    }

    #[test]
    fn each_side_by_its_diagonal() {
        assert_eq!(zone(CARD, 110., 200., true), Zone::Side(Direction::Left));
        assert_eq!(zone(CARD, 690., 200., true), Zone::Side(Direction::Right));
        assert_eq!(zone(CARD, 400., 60., true), Zone::Side(Direction::Up));
        assert_eq!(zone(CARD, 400., 340., true), Zone::Side(Direction::Down));
        // Wider than tall: the diagonals, not the distance in pixels, pick the side.
        assert_eq!(zone(CARD, 200., 80., true), Zone::Side(Direction::Up));
    }

    #[test]
    fn without_swap_the_center_takes_the_nearest_side() {
        assert_eq!(zone(CARD, 420., 200., false), Zone::Side(Direction::Right));
        assert_eq!(zone(CARD, 400., 190., false), Zone::Side(Direction::Up));
    }

    #[test]
    fn a_side_preview_is_that_half() {
        let half = |x, y, w, h| Rect { x, y, w, h };
        assert_eq!(
            preview(CARD, Zone::Side(Direction::Left)),
            half(100., 50., 300., 300.)
        );
        assert_eq!(
            preview(CARD, Zone::Side(Direction::Right)),
            half(400., 50., 300., 300.)
        );
        assert_eq!(
            preview(CARD, Zone::Side(Direction::Up)),
            half(100., 50., 600., 150.)
        );
        assert_eq!(
            preview(CARD, Zone::Side(Direction::Down)),
            half(100., 200., 600., 150.)
        );
    }

    #[test]
    fn the_target_is_the_card_under_the_pointer_but_never_the_source() {
        let rects = vec![
            (
                "a".to_owned(),
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 400.,
                    h: 300.,
                },
            ),
            (
                "b".to_owned(),
                Rect {
                    x: 400.,
                    y: 0.,
                    w: 400.,
                    h: 300.,
                },
            ),
        ];
        assert_eq!(
            target(&rects, "a", 600., 150., true),
            Some(("b".to_owned(), Zone::Swap))
        );
        assert_eq!(target(&rects, "a", 200., 150., true), None, "over itself");
        assert_eq!(target(&rects, "a", 400., 150., true), None, "in the gap");
        assert_eq!(target(&rects, "a", 900., 150., true), None, "outside");
    }

    #[test]
    fn uncard_undoes_card() {
        assert_eq!(super::super::card(uncard(CARD)), CARD);
    }

    #[test]
    fn a_swap_preview_is_the_whole_card() {
        assert_eq!(preview(CARD, Zone::Swap), CARD);
    }
}
