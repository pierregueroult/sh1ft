//! What only macOS does: the Dock badge, the notifications and the Liquid Glass under the
//! terminals, through Objective-C, and the sleep assertions of Keep Awake, through IOKit.
//!
//! Notifications need a bundle (`dev.sh1ft.app`): run from a bare binary, macOS has no app to
//! show them for, and `UNUserNotificationCenter` would raise. Both calls then do nothing.

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSBundle, NSPoint, NSRect, NSSize, NSString};

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// `IOPMAssertionID`.
type AssertionId = u32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    /// The type and name are `CFStringRef`s: an `NSString` is the same object.
    fn IOPMAssertionCreateWithName(
        kind: *const AnyObject,
        level: u32,
        name: *const AnyObject,
        id: *mut AssertionId,
    ) -> i32;
    fn IOPMAssertionRelease(id: AssertionId) -> i32;
}

/// `kIOPMAssertionLevelOn`.
const ASSERTION_ON: u32 = 255;

/// The sleep assertions Keep Awake holds. macOS drops them when the process ends; dropping
/// this releases them sooner.
#[derive(Default)]
pub struct SleepHold {
    system: Option<AssertionId>,
    display: Option<AssertionId>,
}

impl SleepHold {
    /// Creates or releases the assertions so they match `hold`.
    pub fn set(&mut self, hold: crate::awake::Hold) {
        sync_assertion(&mut self.system, hold.system, "PreventUserIdleSystemSleep");
        sync_assertion(
            &mut self.display,
            hold.display,
            "PreventUserIdleDisplaySleep",
        );
    }
}

impl Drop for SleepHold {
    fn drop(&mut self) {
        self.set(crate::awake::Hold::default());
    }
}

fn sync_assertion(held: &mut Option<AssertionId>, wanted: bool, kind: &str) {
    match (held.is_some(), wanted) {
        (false, true) => {
            let kind = NSString::from_str(kind);
            let name = NSString::from_str("sh1ft");
            let mut id: AssertionId = 0;
            // SAFETY: IOKit's documented call; both strings outlive it, `id` is a valid out slot.
            let result = unsafe {
                IOPMAssertionCreateWithName(
                    Retained::as_ptr(&kind).cast(),
                    ASSERTION_ON,
                    Retained::as_ptr(&name).cast(),
                    &mut id,
                )
            };
            // kIOReturnSuccess: anything else holds nothing, and the next change tries again.
            if result == 0 {
                *held = Some(id);
            }
        }
        (true, false) => {
            if let Some(id) = held.take() {
                // SAFETY: an id this process created and has not released.
                unsafe { IOPMAssertionRelease(id) };
            }
        }
        _ => {}
    }
}

/// Whether this macOS has Liquid Glass (`NSGlassEffectView`, macOS 26).
pub fn glass_available() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// The Dock icon's badge: the number of agents waiting, none at 0.
pub fn set_badge(count: usize) {
    let Some(app) = AnyClass::get(c"NSApplication") else {
        return;
    };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    // SAFETY: AppKit's documented selectors, called on the main thread like every UI call here.
    unsafe {
        let app: *mut AnyObject = msg_send![app, sharedApplication];
        if app.is_null() {
            return;
        }
        let tile: *mut AnyObject = msg_send![app, dockTile];
        if tile.is_null() {
            return;
        }
        let label: *const NSString = label.as_deref().map_or(std::ptr::null(), |l| l);
        let _: () = msg_send![tile, setBadgeLabel: label];
    }
}

/// Asks once for the right to show notifications; macOS remembers the answer.
pub fn ask_to_notify() {
    let Some(center) = center() else {
        return;
    };
    // Alert and sound: UNAuthorizationOptionAlert (4) | UNAuthorizationOptionSound (2).
    let options: usize = 4 | 2;
    let done = RcBlock::new(|_granted: Bool, _error: *mut AnyObject| {});
    // SAFETY: the documented selector; the block lives as long as the center needs it.
    unsafe {
        let _: () = msg_send![
            &*center,
            requestAuthorizationWithOptions: options,
            completionHandler: &*done
        ];
    }
}

/// Shows a notification; a newer one with the same `id` replaces it.
pub fn notify(id: &str, title: &str, body: &str) {
    let Some(center) = center() else {
        return;
    };
    let (Some(content_class), Some(request_class)) = (
        AnyClass::get(c"UNMutableNotificationContent"),
        AnyClass::get(c"UNNotificationRequest"),
    ) else {
        return;
    };
    let id = NSString::from_str(id);
    let title = NSString::from_str(title);
    let body = NSString::from_str(body);
    // SAFETY: the documented selectors; nil is the documented "deliver now" trigger and the
    // completion handler is nullable.
    unsafe {
        let content: Option<Retained<AnyObject>> = msg_send![content_class, new];
        let Some(content) = content else {
            return;
        };
        let _: () = msg_send![&*content, setTitle: &*title];
        let _: () = msg_send![&*content, setBody: &*body];
        let request: *mut AnyObject = msg_send![
            request_class,
            requestWithIdentifier: &*id,
            content: &*content,
            trigger: std::ptr::null::<AnyObject>()
        ];
        if request.is_null() {
            return;
        }
        let _: () = msg_send![
            &*center,
            addNotificationRequest: request,
            withCompletionHandler: std::ptr::null::<AnyObject>()
        ];
    }
}

/// The notification center, only inside the app's bundle.
fn center() -> Option<Retained<AnyObject>> {
    let bundled = NSBundle::mainBundle().bundleIdentifier().is_some();
    if !bundled {
        return None;
    }
    let class = AnyClass::get(c"UNUserNotificationCenter")?;
    // SAFETY: the documented class method, in a bundled app.
    unsafe { msg_send![class, currentNotificationCenter] }
}

/// A card from the view's top left corner, in the view's own coordinates: AppKit counts y
/// from the bottom unless the view is flipped. `[x, y, width, height]`.
fn in_view(card: [f64; 4], height: f64, flipped: bool) -> [f64; 4] {
    let [x, y, w, h] = card;
    if flipped {
        card
    } else {
        [x, height - y - h, w, h]
    }
}

/// `NSWindowBelow`, for `addSubview:positioned:relativeTo:`.
const BELOW: isize = -1;

/// `NSBoxCustom`: a plain filled box.
const BOX_CUSTOM: isize = 4;

/// One `NSGlassEffectView` per terminal card, under GPUI's view: the window's backdrop leaves
/// the cards open, so the glass shows through them and only there. Over each glass, a veil
/// (`inactive_veil`) shows while the window is in the background.
#[derive(Default)]
pub struct GlassLayer {
    /// Each card's glass and veil.
    views: Vec<(Retained<AnyObject>, Retained<AnyObject>)>,
    /// What the views show now: the cards, the style, the tint, whether the window is active.
    shown: (Vec<[f64; 4]>, isize, [f64; 4], bool),
}

impl GlassLayer {
    /// Puts one glass under each card. `view` is GPUI's `NSView`; `style` is
    /// `NSGlassEffectViewStyle` (0 regular, 1 clear); `tint` is sRGB `[r, g, b, a]`; `active`
    /// says whether the window is in front. Does nothing when nothing changed.
    pub fn sync(
        &mut self,
        view: *mut AnyObject,
        cards: &[[f64; 4]],
        style: isize,
        tint: [f64; 4],
        active: bool,
        radius: f64,
    ) {
        let wanted = (cards.to_vec(), style, tint, active);
        if self.shown == wanted {
            return;
        }
        let (Some(class), Some(box_class), Some(color_class)) = (
            AnyClass::get(c"NSGlassEffectView"),
            AnyClass::get(c"NSBox"),
            AnyClass::get(c"NSColor"),
        ) else {
            return;
        };
        if view.is_null() {
            return;
        }
        // SAFETY: AppKit's documented selectors on GPUI's live view and its superview, on the
        // main thread; the glass views are retained here until removed.
        unsafe {
            let parent: *mut AnyObject = msg_send![view, superview];
            if parent.is_null() {
                return;
            }
            while self.views.len() < cards.len() {
                let glass: Option<Retained<AnyObject>> = msg_send![class, new];
                let veil: Option<Retained<AnyObject>> = msg_send![box_class, new];
                let (Some(glass), Some(veil)) = (glass, veil) else {
                    return;
                };
                let _: () = msg_send![&*veil, setBoxType: BOX_CUSTOM];
                let _: () = msg_send![&*veil, setBorderWidth: 0f64];
                // NSNoTitle.
                let _: () = msg_send![&*veil, setTitlePosition: 0usize];
                // The glass first, then the veil between it and GPUI's view.
                for added in [&glass, &veil] {
                    let _: () = msg_send![
                        parent,
                        addSubview: &**added,
                        positioned: BELOW,
                        relativeTo: view
                    ];
                }
                self.views.push((glass, veil));
            }
            for (glass, veil) in self.views.drain(cards.len()..) {
                let _: () = msg_send![&*glass, removeFromSuperview];
                let _: () = msg_send![&*veil, removeFromSuperview];
            }
            let srgb = |[r, g, b]: [f64; 3], a: f64| -> *mut AnyObject {
                msg_send![color_class, colorWithSRGBRed: r, green: g, blue: b, alpha: a]
            };
            let [r, g, b, a] = tint;
            let color = srgb([r, g, b], a);
            let (veil_rgb, veil_alpha) = inactive_veil([r, g, b]);
            let veil_color = srgb(veil_rgb, 1.);
            let veil_alpha = if active { 0. } else { veil_alpha };
            let flipped: bool = msg_send![view, isFlipped];
            let bounds: NSRect = msg_send![view, bounds];
            for ((glass, veil), card) in self.views.iter().zip(cards) {
                let [x, y, w, h] = in_view(*card, bounds.size.height, flipped);
                let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
                let frame: NSRect = msg_send![view, convertRect: rect, toView: parent];
                let _: () = msg_send![&**glass, setStyle: style];
                let _: () = msg_send![&**glass, setTintColor: color];
                let _: () = msg_send![&**glass, setCornerRadius: radius];
                let _: () = msg_send![&**glass, setFrame: frame];
                let _: () = msg_send![&**veil, setFillColor: veil_color];
                let _: () = msg_send![&**veil, setCornerRadius: radius];
                let _: () = msg_send![&**veil, setFrame: frame];
                let _: () = msg_send![&**veil, setAlphaValue: veil_alpha];
            }
        }
        self.shown = wanted;
    }

    /// Takes every glass away.
    pub fn clear(&mut self) {
        for (glass, veil) in self.views.drain(..) {
            // SAFETY: the documented selector on views this layer added.
            unsafe {
                let _: () = msg_send![&*glass, removeFromSuperview];
                let _: () = msg_send![&*veil, removeFromSuperview];
            }
        }
        self.shown = Default::default();
    }
}

impl Drop for GlassLayer {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The veil over the glass while the window is in the background, where macOS drops the
/// glass's tint: the background a little more saturated, opaque enough to read on. Ghostty's
/// numbers (`TerminalGlassView.tintProperties`). Takes and gives sRGB `[r, g, b]` from 0 to 1.
fn inactive_veil(background: [f64; 3]) -> ([f64; 3], f64) {
    let [r, g, b] = background;
    let light = 0.299 * r + 0.587 * g + 0.114 * b > 0.5;
    // HSB saturation is (max - min) / max: stretching every channel's distance from the max by
    // one factor keeps the hue and the brightness.
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let stretch = if max > min {
        let saturation = (max - min) / max;
        (saturation * 1.2).min(1.) / saturation
    } else {
        1.
    };
    let color = [r, g, b].map(|c| max - (max - c) * stretch);
    (color, if light { 0.35 } else { 0.85 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn the_veil_is_lighter_on_a_light_theme() {
        assert_eq!(inactive_veil([1., 1., 1.]).1, 0.35);
        assert_eq!(inactive_veil([0.1, 0.1, 0.12]).1, 0.85);
    }

    #[test]
    fn the_veil_is_a_fifth_more_saturated() {
        let (color, _) = inactive_veil([0.5, 0.25, 0.25]);
        assert!(close(color, [0.5, 0.2, 0.2]), "{color:?}");
        let (gray, _) = inactive_veil([0.3, 0.3, 0.3]);
        assert!(close(gray, [0.3, 0.3, 0.3]), "{gray:?}");
    }

    #[test]
    fn cards_count_from_the_bottom_in_an_unflipped_view() {
        assert_eq!(
            in_view([10., 20., 100., 50.], 400., false),
            [10., 330., 100., 50.]
        );
        assert_eq!(
            in_view([10., 20., 100., 50.], 400., true),
            [10., 20., 100., 50.]
        );
    }
}
