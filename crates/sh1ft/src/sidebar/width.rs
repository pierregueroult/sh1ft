//! The sidebar's width rules: its bounds, and what a drag on its edge turns into.

use crate::theme::{SIDEBAR_HIDE_BELOW, SIDEBAR_MAX, SIDEBAR_MIN, SIDEBAR_WIDTH};

/// `width` held between the bounds and under `cap` (what the window leaves for the sidebar);
/// the minimum wins when `cap` is below it. Not a number gives the default width.
pub fn clamp_width(width: f32, cap: f32) -> f32 {
    if !width.is_finite() {
        return SIDEBAR_WIDTH;
    }
    width.min(SIDEBAR_MAX).min(cap).max(SIDEBAR_MIN)
}

/// What a drag on the sidebar's edge asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(dead_code)] // read by the sidebar's drag handle, which comes next
pub enum Drag {
    Width(f32),
    Hide,
}

/// The drag with the pointer at `pointer_x`: past the threshold the sidebar hides.
#[allow(dead_code)] // called by the sidebar's drag handle, which comes next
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
