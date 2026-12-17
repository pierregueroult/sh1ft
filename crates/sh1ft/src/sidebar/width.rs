//! The sidebar's width rules: its bounds, and what a drag on its edge turns into.

use crate::theme::{
    CENTER_FLOOR, MAIN_PAD, SIDEBAR_HIDE_BELOW, SIDEBAR_MAX, SIDEBAR_MIN, SIDEBAR_WIDTH,
};

/// `width` held between the bounds and under `cap` (what the window leaves for the sidebar);
/// the minimum wins when `cap` is below it. Not a number gives the default width.
pub fn clamp_width(width: f32, cap: f32) -> f32 {
    if !width.is_finite() {
        return SIDEBAR_WIDTH;
    }
    width.min(SIDEBAR_MAX).min(cap).max(SIDEBAR_MIN)
}

/// The width drawn for a saved `width` in a window `viewport` wide: it gives way so the
/// terminals keep [`CENTER_FLOOR`], never under the minimum. The saved width is not changed, so
/// widening the window brings it back.
pub fn fit_width(width: f32, viewport: f32) -> f32 {
    width
        .min(viewport - MAIN_PAD - CENTER_FLOOR)
        .max(SIDEBAR_MIN)
}

/// What a drag on the sidebar's edge asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drag {
    Width(f32),
    Hide,
}

/// The drag with the pointer at `pointer_x`: past the threshold the sidebar hides.
pub fn drag_to(pointer_x: f32, cap: f32) -> Drag {
    if pointer_x < SIDEBAR_HIDE_BELOW {
        Drag::Hide
    } else {
        Drag::Width(clamp_width(pointer_x, cap))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_window_takes_room_from_the_sidebar_first() {
        // AeroSpace's half of a laptop screen: 623 wide.
        assert_eq!(fit_width(420., 623.), 623. - MAIN_PAD - CENTER_FLOOR);
        assert_eq!(fit_width(420., 1440.), 420.);
        assert_eq!(fit_width(272., 400.), SIDEBAR_MIN);
        assert_eq!(fit_width(300., f32::INFINITY), 300.);
    }

    #[test]
    fn clamp_keeps_the_width_between_the_bounds() {
        assert_eq!(clamp_width(500., 1e4), 420.);
        assert_eq!(clamp_width(100., 1e4), 220.);
        assert_eq!(clamp_width(300., 250.), 250.);
        assert_eq!(clamp_width(300., 150.), 220.);
        assert_eq!(clamp_width(f32::NAN, 1e4), 272.);
    }

    #[test]
    fn a_drag_hides_below_the_threshold() {
        assert_eq!(drag_to(159., 1e4), Drag::Hide);
        assert_eq!(drag_to(160., 1e4), Drag::Width(220.));
        assert_eq!(drag_to(330., 1e4), Drag::Width(330.));
    }
}
