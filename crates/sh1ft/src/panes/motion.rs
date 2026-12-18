//! The selected task's panes in motion: where each card and the focus ring are drawn while the
//! layout they head for has already changed.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use crate::layout::{Dir, Rect};
use crate::motion::{Arm, Tracks};

/// Each shelf chip's bounds at the last paint, by its pane, in window coordinates: where a
/// minimized pane flies to, and where a restored one comes from.
pub(crate) type ChipBounds = Rc<RefCell<HashMap<String, Rect>>>;

#[derive(Default)]
pub(crate) struct PaneMotion {
    /// Each card, by its pane's address, in the panes area's coordinates.
    pub cards: Tracks<Rect>,
    /// The motion the next frame plays, set by the change that asks for it.
    armed: Option<Arm>,
    /// The tab drawn last frame: another one snaps in rather than moving.
    pub tab: Option<u64>,
    /// Bumped for every change drawn as a fade instead of a movement: any change under Reduce
    /// motion.
    pub fade: u64,
    /// Cards that left the layout for the shelf, flying to their chip, by their pane.
    pub flights: Tracks<Rect>,
    /// Cards on their way in, which fade in as they come.
    pub entered: HashSet<String>,
    /// The shelf's panes last frame: a pane back from there comes from its chip.
    pub chips_seen: Vec<String>,
    pub chip_bounds: ChipBounds,
    /// The panes area's top left corner in the window, at the last paint.
    pub panes_origin: Rc<Cell<(f32, f32)>>,
    /// Where a dragged pane would go, under the key `"preview"`: it eases between zones.
    pub preview: Tracks<Rect>,
}

impl PaneMotion {
    /// How many times the panes faded in at their place: once per change under Reduce motion.
    pub fn fades(&self) -> u64 {
        self.fade
    }

    /// Asks the next frame to ease toward the new layout; the first arm of a frame wins.
    pub fn arm(&mut self, arm: Arm) {
        if self.armed.is_none() {
            self.armed = Some(arm);
        }
    }

    /// The motion this frame plays. With macOS Reduce motion on, none: everything snaps and the
    /// panes fade in at their place.
    pub fn take_arm(&mut self) -> Option<Arm> {
        let arm = self.armed.take()?;
        if reduce_motion() {
            self.fade += 1;
            return None;
        }
        Some(arm)
    }

    /// Under Reduce motion, a change that would move fades the panes instead: true then.
    pub fn fade_instead(&mut self) -> bool {
        if reduce_motion() {
            self.fade += 1;
            return true;
        }
        false
    }

    /// Starts a frame of `tab` with the motion armed for it: another tab than last frame's snaps
    /// in, its cards having no places to come from.
    pub fn begin(&mut self, tab: u64, arm: Option<Arm>) -> Option<Arm> {
        if self.tab == Some(tab) {
            return arm;
        }
        self.tab = Some(tab);
        self.cards.clear();
        self.flights.clear();
        self.entered.clear();
        None
    }

    /// Forgets the cards whose way in is over: a later move of theirs keeps them whole.
    pub fn settle(&mut self, now: Instant) {
        let cards = &self.cards;
        self.entered
            .retain(|leaf| cards.get(leaf).is_some_and(|card| card.running(now)));
    }

    /// Something still moves: the window asks for another frame only then.
    pub fn running(&self, now: Instant) -> bool {
        self.cards.running(now) || self.flights.running(now) || self.preview.running(now)
    }

    /// How opaque a card is: one on its way in fades in, one flying to the shelf fades out.
    pub fn opacity(&self, leaf: &str, now: Instant) -> f32 {
        // A flying card stays whole for half its time, then fades as it lands on its chip.
        if let Some(flight) = self.flights.get(leaf) {
            return (1. - (flight.elapsed(now) - 0.5) * 2.).clamp(0., 1.);
        }
        match self.cards.get(leaf) {
            Some(card) if self.entered.contains(leaf) => card.progress(now),
            _ => 1.,
        }
    }

    /// How opaque the chip of a pane flying to the shelf is: it shows over the flight's last
    /// third, as the card lands. `None` once nothing flies to it.
    pub fn landing(&self, leaf: &str, now: Instant) -> Option<f32> {
        let flight = self.flights.get(leaf).filter(|f| f.running(now))?;
        Some(((flight.progress(now) - 2. / 3.) * 3.).clamp(0., 1.))
    }

    /// A chip's bounds, from the panes area's top left corner at `origin` in the window.
    pub fn chip_rect(&self, leaf: &str, origin: (f32, f32)) -> Option<Rect> {
        let bounds = self.chip_bounds.borrow();
        let r = bounds.get(leaf)?;
        Some(Rect {
            x: r.x - origin.0,
            y: r.y - origin.1,
            ..*r
        })
    }
}

/// Where a new pane grows from: the edge it shares with the pane it split, at no width (or no
/// height), on its leading side when it came second, its trailing side when first. `sibling` is
/// [`crate::layout::Layout::sibling`]'s direction and side; a lone pane has none.
pub(crate) fn grow_from(target: Rect, sibling: Option<(Dir, bool)>) -> Rect {
    match sibling {
        None => target,
        Some((Dir::Row, true)) => Rect { w: 0., ..target },
        Some((Dir::Row, false)) => Rect {
            x: target.x + target.w,
            w: 0.,
            ..target
        },
        Some((Dir::Column, true)) => Rect { h: 0., ..target },
        Some((Dir::Column, false)) => Rect {
            y: target.y + target.h,
            h: 0.,
            ..target
        },
    }
}

pub(crate) fn reduce_motion() -> bool {
    crate::motion::reduced()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const R: Rect = Rect {
        x: 100.,
        y: 0.,
        w: 100.,
        h: 100.,
    };

    #[test]
    fn a_second_child_grows_from_its_left_edge() {
        let from = grow_from(R, Some((Dir::Row, true)));
        assert_eq!(from, Rect { w: 0., ..R });
    }

    #[test]
    fn a_first_child_grows_from_its_right_edge() {
        let from = grow_from(R, Some((Dir::Row, false)));
        assert_eq!(
            from,
            Rect {
                x: 200.,
                w: 0.,
                ..R
            }
        );
    }

    #[test]
    fn a_column_child_grows_from_its_top_edge() {
        let from = grow_from(R, Some((Dir::Column, true)));
        assert_eq!(from, Rect { h: 0., ..R });
    }

    #[test]
    fn a_lone_pane_grows_from_nowhere_but_its_place() {
        assert_eq!(grow_from(R, None), R);
    }

    #[test]
    fn a_new_tab_snaps_its_panes_in() {
        let now = Instant::now();
        let mut m = PaneMotion::default();
        assert_eq!(
            m.begin(1, Some(Arm::PANES)),
            None,
            "the first tab drawn snaps"
        );
        m.cards.drive("a", R, now, None);
        assert_eq!(m.begin(1, Some(Arm::PANES)), Some(Arm::PANES));
        let fade = m.fade;
        assert_eq!(m.begin(2, Some(Arm::PANES)), None);
        assert!(m.cards.is_empty(), "the last tab's cards are forgotten");
        assert_eq!(m.fade, fade, "another task shows at once, without a fade");
    }

    #[test]
    fn a_card_that_came_in_moves_later_without_fading() {
        let t0 = Instant::now();
        let mut m = PaneMotion::default();
        m.cards.enter("a", R, R, t0, Arm::PANES);
        m.entered.insert("a".into());
        assert!(m.opacity("a", t0) < 1., "a card on its way in fades in");
        let t1 = t0 + Duration::from_secs(1);
        m.settle(t1);
        let moved = Rect { x: 50., ..R };
        m.cards.drive("a", moved, t1, Some(Arm::PANES));
        assert_eq!(m.opacity("a", t1), 1., "its later moves keep it whole");
    }

    #[test]
    fn a_flying_card_stays_whole_for_half_its_way() {
        let t0 = Instant::now();
        let mut m = PaneMotion::default();
        m.flights
            .enter("a", R, Rect { w: 0., h: 0., ..R }, t0, Arm::SHELF);
        assert_eq!(m.opacity("a", t0 + Duration::from_millis(110)), 1.);
        let late = m.opacity("a", t0 + Duration::from_millis(200));
        assert!(late > 0. && late < 1., "fading as it lands: {late}");
        assert_eq!(m.opacity("a", t0 + Duration::from_millis(240)), 0.);
    }

    #[test]
    fn the_first_arm_of_a_frame_wins() {
        let mut m = PaneMotion::default();
        m.arm(Arm::SHELF);
        m.arm(Arm::PANES);
        assert_eq!(m.armed, Some(Arm::SHELF));
    }

    #[test]
    fn an_arm_is_taken_once() {
        let mut m = PaneMotion::default();
        m.arm(Arm::PANES);
        m.take_arm();
        assert_eq!(m.take_arm(), None);
    }
}
