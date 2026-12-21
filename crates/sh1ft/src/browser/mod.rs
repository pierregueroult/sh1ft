//! The browser pane: a task's headless Chromium, drawn from its screencast beside the task's
//! terminals. This module names its layout leaf and maps the pane onto the page; `view` draws
//! the frames and sends the owner's input.

pub(crate) mod overlay;
pub(crate) mod paint;
pub mod view;

use gpui::{Bounds, Pixels, Point, Size, point, px, size};

/// What a browser leaf's name starts with in a tab's layout.
const LEAF_PREFIX: &str = "browser:";

/// The layout leaf of the browser of the task with that key.
pub fn browser_leaf(task: &str) -> String {
    format!("{LEAF_PREFIX}{task}")
}

/// The task key a browser leaf shows; `None` for any other leaf.
pub fn browser_target(leaf: &str) -> Option<&str> {
    leaf.strip_prefix(LEAF_PREFIX)
}

/// At most `max` chars of `text`, cut on a char boundary.
pub fn capped(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

/// At most `max` chars of `text` (`max` above 0), cut on a char boundary; a cut text ends with
/// `…`, which counts in `max`.
pub fn ellipsized(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some(_) => format!("{}…", capped(text, max.saturating_sub(1))),
        None => text.to_owned(),
    }
}

/// Where a page frame is drawn in its pane: scaled to fit whole, centered, bars around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// Window pixels per page pixel.
    pub scale: f32,
    pub origin: Point<Pixels>,
    pub size: Size<Pixels>,
}

/// Fits a page of `frame` CSS pixels in `pane`, never cropped nor stretched.
pub fn fit(frame: Size<f64>, pane: Bounds<Pixels>) -> Fit {
    let (pane_w, pane_h) = (f32::from(pane.size.width), f32::from(pane.size.height));
    let (frame_w, frame_h) = (frame.width as f32, frame.height as f32);
    let scale = if frame_w > 0. && frame_h > 0. {
        (pane_w / frame_w).min(pane_h / frame_h).max(0.)
    } else {
        0.
    };
    let (w, h) = (frame_w * scale, frame_h * scale);
    Fit {
        scale,
        origin: point(
            pane.origin.x + px((pane_w - w) / 2.),
            pane.origin.y + px((pane_h - h) / 2.),
        ),
        size: size(px(w), px(h)),
    }
}

impl Fit {
    /// The page point under a window point; `None` in the bars around the page.
    pub fn to_page(&self, p: Point<Pixels>) -> Option<(f64, f64)> {
        if self.scale <= 0. {
            return None;
        }
        let x = f32::from(p.x - self.origin.x);
        let y = f32::from(p.y - self.origin.y);
        let inside = (0. ..f32::from(self.size.width)).contains(&x)
            && (0. ..f32::from(self.size.height)).contains(&y);
        inside.then(|| (f64::from(x / self.scale), f64::from(y / self.scale)))
    }

    /// The page point nearest a window point, on the frame's edge for one outside it; `None`
    /// before a frame has a size.
    pub fn clamp_to_page(&self, p: Point<Pixels>) -> Option<(f64, f64)> {
        if self.scale <= 0. {
            return None;
        }
        let x = f32::from(p.x - self.origin.x).clamp(0., f32::from(self.size.width));
        let y = f32::from(p.y - self.origin.y).clamp(0., f32::from(self.size.height));
        Some((f64::from(x / self.scale), f64::from(y / self.scale)))
    }

    /// Where the frame is drawn.
    pub fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(self.origin, self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(0.)), size(px(w), px(h)))
    }

    #[test]
    fn a_wide_frame_letterboxes_top_and_bottom() {
        let fit = fit(size(1280., 800.), pane(640., 600.));
        assert_eq!(fit.scale, 0.5);
        assert_eq!(fit.size, size(px(640.), px(400.)));
        assert_eq!(
            fit.origin,
            point(px(0.), px(100.)),
            "100 px bars above and below"
        );
    }

    #[test]
    fn a_tall_pane_letterboxes_left_and_right() {
        let fit = fit(size(1280., 800.), pane(1600., 400.));
        assert_eq!(fit.scale, 0.5);
        assert_eq!(fit.origin, point(px(480.), px(0.)));
    }

    #[test]
    fn a_click_maps_back_through_the_scale() {
        let fit = fit(size(1280., 800.), pane(640., 600.));
        assert_eq!(fit.to_page(point(px(320.), px(300.))), Some((640., 400.)));
        assert_eq!(fit.to_page(point(px(0.), px(100.))), Some((0., 0.)));
    }

    #[test]
    fn a_click_in_the_bars_is_outside() {
        let fit = fit(size(1280., 800.), pane(640., 600.));
        assert_eq!(fit.to_page(point(px(320.), px(50.))), None);
        assert_eq!(fit.to_page(point(px(320.), px(500.))), None);
    }

    #[test]
    fn a_leaf_names_its_task() {
        assert_eq!(browser_leaf("k1"), "browser:k1");
        assert_eq!(browser_target("browser:k1"), Some("k1"));
        assert_eq!(browser_target("diff:t1"), None);
        assert_eq!(browser_target("t1"), None);
    }
}
