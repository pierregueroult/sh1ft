//! What only macOS does: the Dock badge and the notifications, through Objective-C, and the
//! sleep assertions of Keep Awake, through IOKit.
//!
//! Notifications need a bundle (`dev.sh1ft.app`): run from a bare binary, macOS has no app to
//! show them for, and `UNUserNotificationCenter` would raise. Both calls then do nothing.

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::{NSBundle, NSString};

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

/// macOS "Reduce motion" (Accessibility, Display), read each time: turning it on takes effect
/// without a relaunch.
pub fn reduce_motion() -> bool {
    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    // SAFETY: AppKit's documented class method and property, read on the main thread.
    let reduce: Bool = unsafe {
        let workspace: Retained<AnyObject> = msg_send![class, sharedWorkspace];
        msg_send![&*workspace, accessibilityDisplayShouldReduceMotion]
    };
    reduce.as_bool()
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

/// Whether a window of the app can be seen (`NSApplicationOcclusionStateVisible`): false while
/// the app is hidden, its windows minimized, covered or on another Space.
pub fn app_visible() -> bool {
    let Some(class) = AnyClass::get(c"NSApplication") else {
        return true;
    };
    // NSApplicationOcclusionStateVisible.
    const VISIBLE: usize = 1 << 1;
    // SAFETY: AppKit's documented selectors, called on the main thread like every UI call here.
    unsafe {
        let app: *mut AnyObject = msg_send![class, sharedApplication];
        if app.is_null() {
            return true;
        }
        let state: usize = msg_send![app, occlusionState];
        state & VISIBLE != 0
    }
}

/// Calls back with [`app_visible`] on each change of the app's occlusion state, until dropped.
pub struct OcclusionWatch {
    token: Retained<AnyObject>,
}

impl OcclusionWatch {
    pub fn new(on_change: impl Fn(bool) + 'static) -> Option<OcclusionWatch> {
        let class = AnyClass::get(c"NSNotificationCenter")?;
        let name = NSString::from_str("NSApplicationDidChangeOcclusionStateNotification");
        let block = RcBlock::new(move |_note: *mut AnyObject| on_change(app_visible()));
        // SAFETY: the documented selectors; a nil queue runs the block on the posting thread,
        // the main one, and the center keeps a copy of the block until the observer goes.
        unsafe {
            let center: *mut AnyObject = msg_send![class, defaultCenter];
            if center.is_null() {
                return None;
            }
            let token: Option<Retained<AnyObject>> = msg_send![
                center,
                addObserverForName: &*name,
                object: std::ptr::null::<AnyObject>(),
                queue: std::ptr::null::<AnyObject>(),
                usingBlock: &*block
            ];
            token.map(|token| OcclusionWatch { token })
        }
    }
}

impl Drop for OcclusionWatch {
    fn drop(&mut self) {
        let Some(class) = AnyClass::get(c"NSNotificationCenter") else {
            return;
        };
        // SAFETY: the documented selectors; the token is the one the center returned.
        unsafe {
            let center: *mut AnyObject = msg_send![class, defaultCenter];
            if !center.is_null() {
                let _: () = msg_send![center, removeObserver: &*self.token];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OcclusionWatch;

    /// The observer registers (the block and the selectors match AppKit's) and goes on drop.
    #[test]
    fn an_occlusion_watch_registers_and_goes() {
        let watch = OcclusionWatch::new(|_| {});
        assert!(watch.is_some(), "the center returned an observer");
        drop(watch);
    }
}
