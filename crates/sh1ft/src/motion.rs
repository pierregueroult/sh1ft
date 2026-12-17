//! Motion: values eased from where they are drawn to where the layout puts them.
//!
//! The window hands every render the layout's targets. A target only eases when a change armed
//! it (a key, a click, a drop): a window resize or a divider drag gives unarmed targets, which
//! snap, so they keep following the pointer live. Motion never delays a change: the workspace has
//! already moved, only the drawing catches up.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::layout::Rect;

static STILL: AtomicBool = AtomicBool::new(false);

/// Turns every motion of the process off, as macOS Reduce motion does: changes snap or fade.
/// Tests that read where things are drawn hold the app still, so they see the layout at rest.
pub fn hold_still() {
    STILL.store(true, Ordering::Relaxed);
}

/// Whether changes snap rather than move: the app is held still, or macOS asks for less motion.
pub fn reduced() -> bool {
    STILL.load(Ordering::Relaxed) || platform_reduces()
}

#[cfg(target_os = "macos")]
fn platform_reduces() -> bool {
    crate::macos::reduce_motion()
}

#[cfg(not(target_os = "macos"))]
fn platform_reduces() -> bool {
    false
}

/// A value that can be drawn part way between two others.
pub trait Lerp: Copy + PartialEq {
    fn lerp(a: Self, b: Self, t: f32) -> Self;
}

impl Lerp for f32 {
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }
}

impl Lerp for Rect {
    fn lerp(a: Rect, b: Rect, t: f32) -> Rect {
        Rect {
            x: f32::lerp(a.x, b.x, t),
            y: f32::lerp(a.y, b.y, t),
            w: f32::lerp(a.w, b.w, t),
            h: f32::lerp(a.h, b.h, t),
        }
    }
}

/// How a motion spends its time: moves start and end slowly, entrances arrive fast and settle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ease {
    InOut,
    Out,
}

impl Ease {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        match self {
            Ease::InOut => gpui::ease_in_out(t),
            Ease::Out => gpui::ease_out_quint()(t),
        }
    }
}

/// A motion's length and curve. Starting values, tuned by eye on the real app, never past 250 ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arm {
    pub dur: Duration,
    pub ease: Ease,
}

const fn arm(ms: u64) -> Arm {
    Arm {
        dur: Duration::from_millis(ms),
        ease: Ease::InOut,
    }
}

impl Arm {
    pub const SIDEBAR: Arm = arm(200);
    pub const FOLD: Arm = arm(160);
    pub const HIGHLIGHT: Arm = arm(160);
    pub const FADE: Arm = Arm {
        dur: Duration::from_millis(120),
        ease: Ease::Out,
    };
    pub const PANES: Arm = arm(220);
    pub const CLOSE: Arm = arm(180);
    /// To and from the shelf: off quickly, settling slowly.
    pub const SHELF: Arm = Arm {
        dur: Duration::from_millis(240),
        ease: Ease::Out,
    };
    pub const DROP: Arm = arm(220);
    pub const PREVIEW: Arm = arm(100);

    /// How far along a motion started at `start` is at `now`, eased, from 0 to 1.
    pub fn progress(self, start: Instant, now: Instant) -> f32 {
        if self.dur.is_zero() {
            return 1.;
        }
        let t = now.saturating_duration_since(start).as_secs_f32() / self.dur.as_secs_f32();
        self.ease.apply(t)
    }
}

/// One value on its way from `from` to `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween<T: Lerp> {
    from: T,
    to: T,
    start: Instant,
    arm: Arm,
}

impl<T: Lerp> Tween<T> {
    /// A value at rest.
    pub fn settled(v: T, now: Instant) -> Self {
        Tween {
            from: v,
            to: v,
            start: now,
            arm: Arm {
                dur: Duration::ZERO,
                ease: Ease::InOut,
            },
        }
    }

    pub fn new(from: T, to: T, now: Instant, arm: Arm) -> Self {
        Tween {
            from,
            to,
            start: now,
            arm,
        }
    }

    pub fn at(&self, now: Instant) -> T {
        T::lerp(self.from, self.to, self.arm.progress(self.start, now))
    }

    pub fn target(&self) -> T {
        self.to
    }

    pub fn from(&self) -> T {
        self.from
    }

    /// How far along it is, eased, from 0 to 1.
    pub fn progress(&self, now: Instant) -> f32 {
        self.arm.progress(self.start, now)
    }

    /// How much of its time has passed, from 0 to 1, without the easing.
    pub fn elapsed(&self, now: Instant) -> f32 {
        if self.arm.dur.is_zero() {
            return 1.;
        }
        (now.saturating_duration_since(self.start).as_secs_f32() / self.arm.dur.as_secs_f32())
            .min(1.)
    }

    pub fn running(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) < self.arm.dur
    }

    /// Goes toward `target`: eased from where it is drawn when armed; when not, a running motion
    /// keeps its course and timing toward the new target, a resting one snaps.
    pub fn drive(&mut self, target: T, now: Instant, arm: Option<Arm>) -> T {
        if target != self.to {
            *self = match arm {
                Some(arm) => Tween::new(self.at(now), target, now, arm),
                None if self.running(now) => Tween {
                    to: target,
                    ..*self
                },
                None => Tween::settled(target, now),
            };
        }
        self.at(now)
    }
}

/// Values by key, such as each pane's card by its address.
#[derive(Debug)]
pub struct Tracks<T: Lerp> {
    map: HashMap<String, Tween<T>>,
}

impl<T: Lerp> Default for Tracks<T> {
    fn default() -> Self {
        Tracks {
            map: HashMap::new(),
        }
    }
}

impl<T: Lerp> Tracks<T> {
    /// Where `key` is drawn this frame, heading for `target` ([`Tween::drive`]); a new key rests
    /// at its target.
    pub fn drive(&mut self, key: &str, target: T, now: Instant, arm: Option<Arm>) -> T {
        match self.map.get_mut(key) {
            Some(tween) => tween.drive(target, now, arm),
            None => {
                self.map.insert(key.to_owned(), Tween::settled(target, now));
                target
            }
        }
    }

    /// Starts `key` at `from` on its way to `target`, whatever it was doing.
    pub fn enter(&mut self, key: &str, from: T, target: T, now: Instant, arm: Arm) -> T {
        let tween = Tween::new(from, target, now, arm);
        self.map.insert(key.to_owned(), tween);
        tween.at(now)
    }

    pub fn get(&self, key: &str) -> Option<&Tween<T>> {
        self.map.get(key)
    }

    /// The keys tracked, in no order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    /// Forgets the tracks whose tween is over.
    pub fn retain_running(&mut self, now: Instant) {
        self.map.retain(|_, tween| tween.running(now));
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.map.retain(|key, _| keep(key));
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Something still moves: the window asks for another frame only then.
    pub fn running(&self, now: Instant) -> bool {
        self.map.values().any(|t| t.running(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Rect = Rect {
        x: 0.,
        y: 0.,
        w: 100.,
        h: 100.,
    };
    const B: Rect = Rect { x: 100., ..A };
    const C: Rect = Rect { x: 200., ..A };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_tween_starts_at_from_and_ends_at_to() {
        let t0 = Instant::now();
        let t = Tween::new(A, B, t0, Arm::PANES);
        assert_eq!(t.at(t0), A);
        assert_eq!(t.at(t0 + ms(220)), B);
        assert!(t.running(t0 + ms(100)));
        assert!(!t.running(t0 + ms(221)));
    }

    #[test]
    fn ease_in_out_is_half_way_at_half_time() {
        let t0 = Instant::now();
        let x = Tween::new(A, B, t0, Arm::PANES).at(t0 + ms(110)).x;
        assert!((x - 50.).abs() < 0.5, "{x}");
    }

    #[test]
    fn an_unarmed_change_snaps() {
        let t0 = Instant::now();
        let mut tracks = Tracks::default();
        tracks.drive("p", A, t0, None);
        assert_eq!(tracks.drive("p", B, t0, None), B);
        assert!(!tracks.running(t0));
    }

    #[test]
    fn an_armed_change_eases_from_the_drawn_value() {
        let t0 = Instant::now();
        let mut tracks = Tracks::default();
        tracks.drive("p", A, t0, None);
        tracks.drive("p", B, t0, Some(Arm::PANES));
        let mid = t0 + ms(110);
        let drawn = tracks.get("p").unwrap().at(mid);
        assert_eq!(tracks.drive("p", C, mid, Some(Arm::PANES)), drawn);
        assert_eq!(tracks.get("p").unwrap().from(), drawn);
        assert!(tracks.running(mid + ms(1)));
    }

    #[test]
    fn a_running_tween_is_retargeted_not_restarted() {
        let t0 = Instant::now();
        let mut tracks = Tracks::default();
        tracks.drive("p", A, t0, None);
        tracks.drive("p", B, t0, Some(Arm::PANES));
        let drawn = tracks.drive("p", C, t0 + ms(50), None);
        assert!(
            drawn.x < 50.,
            "it keeps its course, no jump to C: {drawn:?}"
        );
        assert!(tracks.running(t0 + ms(51)));
        assert_eq!(tracks.get("p").unwrap().at(t0 + ms(220)), C);
        assert!(!tracks.running(t0 + ms(221)));
    }

    #[test]
    fn idle_tracks_ask_no_frame() {
        let t0 = Instant::now();
        let mut tracks = Tracks::default();
        tracks.drive("p", A, t0, None);
        tracks.drive("p", B, t0, Some(Arm::PANES));
        assert!(tracks.running(t0 + ms(10)));
        assert!(!tracks.running(t0 + ms(400)));
        let mut rest = Tracks::default();
        rest.drive("q", A, t0, Some(Arm::PANES));
        assert!(!rest.running(t0), "a new key rests at its target");
    }

    #[test]
    fn enter_starts_from_the_given_rect() {
        let t0 = Instant::now();
        let mut tracks = Tracks::default();
        let from = Rect { w: 0., ..B };
        assert_eq!(tracks.enter("p", from, B, t0, Arm::PANES), from);
        assert_eq!(tracks.drive("p", B, t0 + ms(220), None), B);
    }

    #[test]
    fn a_zero_length_arm_is_done_at_once() {
        let t0 = Instant::now();
        let arm = Arm {
            dur: Duration::ZERO,
            ease: Ease::InOut,
        };
        assert_eq!(Tween::new(A, B, t0, arm).at(t0), B);
    }
}
