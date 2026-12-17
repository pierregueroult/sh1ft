//! The selected task's panes in motion: where each card and the focus ring are drawn while the
//! layout they head for has already changed.

use std::time::Instant;

use crate::layout::Rect;
use crate::motion::{Arm, Tracks};

#[derive(Default)]
pub(crate) struct PaneMotion {
    /// Each card, by its pane's address, in the panes area's coordinates.
    pub cards: Tracks<Rect>,
    /// The focused card's accent ring, under the key `"ring"`.
    pub ring: Tracks<Rect>,
    /// The motion the next frame plays, set by the change that asks for it.
    armed: Option<Arm>,
    /// The tab drawn last frame: another one snaps in rather than moving.
    pub tab: Option<u64>,
    /// The pane focused last frame: the ring moves only when the focus does.
    pub focused: Option<String>,
    /// Bumped for every change drawn as a fade instead of a movement (Reduce motion).
    pub fade: u64,
}

impl PaneMotion {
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

    /// Something still moves: the window asks for another frame only then.
    pub fn running(&self, now: Instant) -> bool {
        self.cards.running(now) || self.ring.running(now)
    }
}

#[cfg(target_os = "macos")]
fn reduce_motion() -> bool {
    crate::macos::reduce_motion()
}

#[cfg(not(target_os = "macos"))]
fn reduce_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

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
