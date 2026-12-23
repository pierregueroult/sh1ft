//! Draws a task browser's frames and sends the owner's input to its page.
//!
//! Every Chromium call and every JPEG decode runs off the UI thread: the UI thread only paints.
//! Chromium keeps a few frames in flight and sends no more until one is acknowledged; a frame
//! is acknowledged only by a paint (or the stream's end), with the unpainted ones it replaced.
//! A window that draws nothing (hidden, minimized, occluded: GPUI stops drawing it) so stops
//! the stream by itself, and the next paint starts it again. One image lives in the sprite
//! atlas: the previous one is dropped in the paint that replaces it.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, ClipboardItem, Context, Corners, EventEmitter, FocusHandle, Focusable,
    ImageFormat, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, RenderImage,
    ScrollWheelEvent, SharedString, Size, Styled, Task, WeakEntity, Window, canvas, div, px, size,
};
use sh1ft_browser::{Browser, Frame, MouseButton as PageButton, Navigation, OwnerInput};

use super::overlay::{BugChip, Overlay};
use super::{Fit, capped, fit, paint};
use crate::theme;

/// A pane resized waits this long before the stream starts again at its new size: a divider
/// drag restarts it once.
const RESIZE_SETTLE: Duration = Duration::from_millis(150);
/// The page's title and address are read again at most this often while frames come.
const INFO_EVERY: Duration = Duration::from_millis(500);
/// One wheel line, in window pixels.
const WHEEL_LINE: f32 = 20.;
/// What the pane keeps of a page's title, in chars, and of its address (percent-encoded, so a
/// char a byte): enough to read, never a page's whole text.
const TITLE_MAX: usize = 512;
const URL_MAX: usize = 2048;

/// What the pane asks of its window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserViewEvent {
    /// The owner's navigation from the address field.
    Navigate(Navigation),
    /// The address field changed: the bar draws it.
    Changed,
    /// The page's title or address changed: the bar draws them, and the page's bugs may have
    /// started over.
    Navigated,
    /// The owner clicked the take control pill: take the page, or give it back.
    ToggleControl,
    /// The owner clicked a bug chip: its panel opened and waits for its text.
    OpenBug(BugChip),
}

/// The text panel over the frame that a bug chip opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BugPanel {
    pub chip: BugChip,
    /// `None` until the window has read it.
    pub text: Option<String>,
}

/// A decoded frame not painted yet, and the browser to acknowledge it to.
/// What goes to the page, in the owner's order: an input, or the selection read for `cmd-c` and
/// `cmd-x` once the inputs before it (a `cmd-a`, say) are done.
enum Step {
    Input(OwnerInput),
    Copy,
    Cut,
}

struct Decoded {
    image: Arc<RenderImage>,
    page: Size<f64>,
    frame: i64,
    browser: Arc<Browser>,
}

impl Decoded {
    /// Its acknowledgment; its image goes.
    fn ack(self) -> Ack {
        (self.browser, self.frame)
    }
}

/// A frame acknowledged once painted, or once the stream ends.
type Ack = (Arc<Browser>, i64);

/// The frames read and not painted yet: the newest, to paint, and the acknowledgments of the
/// ones it replaced. Only a paint or the stream's end acknowledges them: a window that paints
/// nothing (hidden, minimized, occluded) keeps Chromium's frames in flight, and Chromium sends
/// no more.
struct Waiting<T, A> {
    next: Option<T>,
    skipped: Vec<A>,
}

impl<T, A> Default for Waiting<T, A> {
    fn default() -> Self {
        Waiting {
            next: None,
            skipped: Vec::new(),
        }
    }
}

impl<T, A> Waiting<T, A> {
    /// `frame` waits for the paint; the one it replaces keeps only its acknowledgment.
    fn put(&mut self, frame: T, ack: impl FnOnce(T) -> A) {
        if let Some(old) = self.next.replace(frame) {
            self.skipped.push(ack(old));
        }
    }

    /// The frame to paint, and the acknowledgments to send once it is painted.
    fn take(&mut self) -> Option<(T, Vec<A>)> {
        let next = self.next.take()?;
        Some((next, std::mem::take(&mut self.skipped)))
    }

    /// Every acknowledgment, the newest frame's last, for the stream's end.
    fn drain(&mut self, ack: impl FnOnce(T) -> A) -> Vec<A> {
        let mut all = std::mem::take(&mut self.skipped);
        all.extend(self.next.take().map(ack));
        all
    }
}

/// What the paint shares with the view: the frames to paint next, the one on screen, and where
/// it was drawn.
#[derive(Default)]
struct Screen {
    waiting: Waiting<Decoded, Ack>,
    shown: Option<(Arc<RenderImage>, Size<f64>)>,
    fit: Option<Fit>,
    /// The canvas size in device pixels at the last paint.
    canvas: Option<(u32, u32)>,
    /// Where the frame was drawn, in the canvas's coordinates: the overlay sits on it.
    frame: Option<gpui::Bounds<Pixels>>,
    /// Images put in the atlas, and dropped from it.
    added: u64,
    dropped: u64,
}

pub struct BrowserView {
    focus: FocusHandle,
    browser: Option<Arc<Browser>>,
    visible: bool,
    /// The canvas size the running stream was started for, in device pixels.
    streamed: Option<(u32, u32)>,
    /// The canvas size, as last painted.
    canvas: Option<(u32, u32)>,
    /// Reads the frames; dropping it closes the receiver, and the relay stops the screencast.
    stream: Option<Task<()>>,
    /// A restart at a new size, once the size settles.
    restart: Option<Task<()>>,
    screen: Rc<RefCell<Screen>>,
    /// The owner's input, in order; one at a time goes to the page.
    inputs: VecDeque<Step>,
    /// The buttons the page was sent down and not up yet.
    held: Vec<PageButton>,
    sending: Option<Task<()>>,
    title: String,
    url: String,
    info_at: Option<Instant>,
    info: Option<Task<()>>,
    /// A read planned for when `INFO_EVERY` has passed since the last one.
    info_later: Option<Task<()>>,
    /// The address field's text, while the owner types in it.
    editing: Option<String>,
    frames: u64,
    /// What is drawn over the frame, and the keys of the take control action.
    overlay: Overlay,
    control_caps: Option<Vec<String>>,
    /// While open, the page gets no mouse input and Escape closes it.
    panel: Option<BugPanel>,
    /// An Escape closed the panel: its key up never goes to the page either.
    escape_closed: bool,
}

impl EventEmitter<BrowserViewEvent> for BrowserView {}

impl Focusable for BrowserView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BrowserView {
    pub fn new(cx: &mut Context<Self>) -> BrowserView {
        let focus = cx.focus_handle();
        cx.on_release(|view, cx| {
            let shown = view.screen.borrow_mut().shown.take();
            if let Some((image, _)) = shown {
                cx.drop_image(image, None);
            }
        })
        .detach();
        BrowserView {
            focus,
            browser: None,
            visible: false,
            streamed: None,
            canvas: None,
            stream: None,
            restart: None,
            screen: Rc::default(),
            inputs: VecDeque::new(),
            held: Vec::new(),
            sending: None,
            title: String::new(),
            url: String::new(),
            info_at: None,
            info: None,
            info_later: None,
            editing: None,
            frames: 0,
            overlay: Overlay::default(),
            control_caps: None,
            panel: None,
            escape_closed: false,
        }
    }

    /// What the overlay shows, read by the window from the browser's history.
    pub(crate) fn set_overlay(
        &mut self,
        overlay: Overlay,
        caps: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.overlay != overlay || self.control_caps != caps {
            self.overlay = overlay;
            self.control_caps = caps;
            cx.notify();
        }
    }

    /// The take control pill was clicked: the window takes the page, or gives it back.
    pub(crate) fn toggle_control(&mut self, cx: &mut Context<Self>) {
        cx.emit(BrowserViewEvent::ToggleControl);
    }

    /// A bug chip was clicked: its panel opens over the frame, the pane focused for Escape,
    /// and the window reads its text.
    pub(crate) fn open_panel(
        &mut self,
        chip: BugChip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus);
        self.panel = Some(BugPanel {
            chip: chip.clone(),
            text: None,
        });
        cx.emit(BrowserViewEvent::OpenBug(chip));
        cx.notify();
    }

    /// The text of the panel `chip` opened, unless it closed or another chip's opened since.
    pub(crate) fn fill_panel(&mut self, chip: &BugChip, text: String, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel.as_mut().filter(|panel| panel.chip == *chip) {
            panel.text = Some(text);
            cx.notify();
        }
    }

    /// Closes the bug panel; whether one was open.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) -> bool {
        self.escape_closed = false;
        let open = self.panel.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    /// The page's title, empty before it is known.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The page's address, or the address field's text while the owner types in it.
    pub fn address(&self) -> (&str, bool) {
        match &self.editing {
            Some(text) => (text, true),
            None => (&self.url, false),
        }
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Frames read from the stream, painted or not: for the checks.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Frame images in the sprite atlas, put there and not dropped yet: for the checks.
    pub fn live_images(&self) -> u64 {
        let screen = self.screen.borrow();
        screen.added - screen.dropped
    }

    /// The task's browser while its Chromium runs; another one restarts the stream.
    pub fn set_browser(&mut self, browser: Option<Arc<Browser>>, cx: &mut Context<Self>) {
        let same = match (&self.browser, &browser) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.browser = browser;
        self.inputs.clear();
        self.held.clear();
        self.stop_stream(cx);
        self.update_stream(cx);
        self.refresh_info(cx);
    }

    /// Shown: the pane is in its task's tree, not hidden by a filled pane, and its task is the
    /// one selected. Only a shown pane streams.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.stop_stream(cx);
            self.close_address(cx);
            self.close_panel(cx);
        }
        self.update_stream(cx);
    }

    /// The address field opens on the page's address.
    pub fn edit_address(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            self.editing = Some(self.url.clone());
            cx.emit(BrowserViewEvent::Changed);
        }
    }

    /// The address field closes, what was typed in it dropped: on a click in the page, when
    /// the pane hides or when another pane takes the focus.
    pub fn close_address(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            cx.emit(BrowserViewEvent::Changed);
        }
    }

    /// Ends the stream: an unpainted frame is acknowledged, so the next one finds no reader
    /// and the relay stops the screencast.
    fn stop_stream(&mut self, cx: &App) {
        self.stream = None;
        self.restart = None;
        self.streamed = None;
        let acks = self.screen.borrow_mut().waiting.drain(Decoded::ack);
        for (browser, frame) in acks {
            ack_off_thread(browser, frame, cx);
        }
    }

    /// Starts, restarts or leaves the stream as the pane's state asks.
    fn update_stream(&mut self, cx: &mut Context<Self>) {
        let (Some(canvas), true, Some(_)) = (self.canvas, self.visible, &self.browser) else {
            self.stop_stream(cx);
            return;
        };
        if self.stream.is_none() {
            self.start_stream(canvas, cx);
        } else if self.streamed != Some(canvas) && self.restart.is_none() {
            self.restart = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESIZE_SETTLE).await;
                let _ = this.update(cx, |view, cx| {
                    view.restart = None;
                    if let Some(canvas) = view.canvas
                        && view.streamed != Some(canvas)
                        && view.stream.is_some()
                    {
                        view.start_stream(canvas, cx);
                    }
                });
            }));
        }
    }

    fn start_stream(&mut self, (width, height): (u32, u32), cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else {
            return;
        };
        self.streamed = Some((width, height));
        let renderer = cx.svg_renderer();
        self.stream = Some(cx.spawn(async move |this, cx| {
            let started = {
                let browser = browser.clone();
                cx.background_spawn(
                    async move { browser.page().start_screencast(width, height).await },
                )
                .await
            };
            let Ok(frames) = started else {
                // No stream, so the pane's next change (size, visibility, browser) starts one;
                // nothing starts it from here, so a browser that refuses never loops. Still the
                // pane's stream: a newer one would have dropped this task.
                let _ = this.update(cx, |view, _| {
                    view.stream = None;
                    view.streamed = None;
                });
                return;
            };
            while let Ok(frame) = frames.recv().await {
                let id = frame.id;
                let renderer = renderer.clone();
                let decoded = cx
                    .background_spawn(async move {
                        decode(frame, |image| image.to_image_data(renderer))
                    })
                    .await;
                let Some((image, page)) = decoded else {
                    // Not an image: skipped, and the next one comes.
                    let _ = cx.update(|cx| ack_off_thread(browser.clone(), id, cx));
                    continue;
                };
                let decoded = Decoded {
                    image,
                    page,
                    frame: id,
                    browser: browser.clone(),
                };
                if this.update(cx, |view, cx| view.adopt(decoded, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |view, cx| view.stream_ended(cx));
        }));
    }

    /// The frames ended while the pane still streams (the browser gave up a restart after a
    /// capture): a new stream starts. A start that fails ends without coming here (it only
    /// clears the stream), so a browser that refuses never loops.
    fn stream_ended(&mut self, cx: &mut Context<Self>) {
        self.stop_stream(cx);
        self.update_stream(cx);
    }

    /// A decoded frame waits for the next paint; an unpainted one it replaces is acknowledged
    /// with that paint.
    fn adopt(&mut self, decoded: Decoded, cx: &mut Context<Self>) {
        self.frames += 1;
        self.screen.borrow_mut().waiting.put(decoded, Decoded::ack);
        match info_wait(self.info_at, Instant::now()) {
            None => self.refresh_info(cx),
            Some(wait) => self.refresh_info_after(wait, cx),
        }
        cx.notify();
    }

    /// Reads the page's title and address again, off the UI thread; a read still running is
    /// followed by another, which sees what changed meanwhile.
    fn refresh_info(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = self.browser.clone() else {
            return;
        };
        if self.info.is_some() {
            self.refresh_info_after(INFO_EVERY, cx);
            return;
        }
        self.info_at = Some(Instant::now());
        self.info = Some(cx.spawn(async move |this, cx| {
            let info = cx
                .background_spawn(async move { browser.page().location().await })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.info = None;
                let Ok(info) = info else {
                    return;
                };
                let (title, url) = (capped(&info.title, TITLE_MAX), capped(&info.url, URL_MAX));
                if view.title != title || view.url != url {
                    view.title = title;
                    view.url = url;
                    cx.emit(BrowserViewEvent::Navigated);
                }
            });
        }));
    }

    /// One read after `wait`, the next frames waiting with it: the last frame of a page that
    /// stops drawing is always read for, so the header never keeps a title read mid-navigation.
    fn refresh_info_after(&mut self, wait: Duration, cx: &mut Context<Self>) {
        if self.browser.is_none() || self.info_later.is_some() {
            return;
        }
        self.info_later = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |view, cx| {
                view.info_later = None;
                view.refresh_info(cx);
            });
        }));
    }

    /// The canvas was painted at a new size: the stream follows it.
    fn resized(&mut self, canvas: (u32, u32), cx: &mut Context<Self>) {
        if self.canvas != Some(canvas) {
            self.canvas = Some(canvas);
            self.update_stream(cx);
        }
    }

    /// Queues the owner's input; a mouse move waiting behind another one replaces it.
    fn send(&mut self, input: OwnerInput, cx: &mut Context<Self>) {
        if self.browser.is_none() {
            return;
        }
        enqueue(&mut self.inputs, Step::Input(input));
        self.pump(cx);
    }

    /// Queues the selection's read behind the inputs already queued.
    fn queue(&mut self, step: Step, cx: &mut Context<Self>) {
        if self.browser.is_some() {
            self.inputs.push_back(step);
            self.pump(cx);
        }
    }

    /// Sends the next queued input once the previous one has its answer.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        let (Some(step), Some(browser)) = (self.inputs.pop_front(), self.browser.clone()) else {
            return;
        };
        self.sending = Some(cx.spawn(async move |this, cx| {
            let input = match step {
                Step::Input(input) => input,
                Step::Copy | Step::Cut => {
                    let selected = cx
                        .background_spawn(async move { browser.page().selection().await })
                        .await;
                    let cut = matches!(step, Step::Cut);
                    let _ = this.update(cx, |view, cx| {
                        view.sending = None;
                        view.selected(selected.ok(), cut, cx);
                    });
                    return;
                }
            };
            let _ = cx
                .background_spawn(async move { browser.page().input(input).await })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.sending = None;
                view.pump(cx);
            });
        }));
    }

    /// The selection read: it goes to the system clipboard (Chromium's own clipboard is not
    /// the system's); for a cut, the page then cuts it, ahead of what came after.
    fn selected(&mut self, text: Option<String>, cut: bool, cx: &mut Context<Self>) {
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if cut && let Ok(key) = Keystroke::parse("cmd-x") {
            let keys = [false, true]
                .into_iter()
                .filter_map(|down| owner_key(&key, down));
            for input in keys {
                self.inputs.push_front(Step::Input(input));
            }
        }
        self.pump(cx);
    }

    /// Where the page lies under a window point; `None` off the page.
    fn page_point(&self, at: gpui::Point<Pixels>) -> Option<(f64, f64)> {
        self.screen.borrow().fit?.to_page(at)
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A click outside the bug panel closes it, and goes no further.
        if self.close_panel(cx) {
            return;
        }
        // A click in the page leaves the address field: the keys go to the page again.
        self.close_address(cx);
        window.focus(&self.focus);
        let (Some((x, y)), Some(button)) = (self.page_point(e.position), page_button(e.button))
        else {
            return;
        };
        let clicks = u32::try_from(e.click_count).unwrap_or(1);
        if !self.held.contains(&button) {
            self.held.push(button);
        }
        self.send(OwnerInput::MouseMove { x, y }, cx);
        self.send(
            OwnerInput::MouseDown {
                x,
                y,
                button,
                clicks,
            },
            cx,
        );
    }

    fn mouse_up(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(button) = page_button(e.button) else {
            return;
        };
        let held = self.held.contains(&button);
        self.held.retain(|b| *b != button);
        let fit = self.screen.borrow().fit;
        let Some((x, y)) = release_point(fit, e.position, held) else {
            return;
        };
        let clicks = u32::try_from(e.click_count).unwrap_or(1);
        self.send(
            OwnerInput::MouseUp {
                x,
                y,
                button,
                clicks,
            },
            cx,
        );
        // A click may have followed a link.
        self.refresh_info(cx);
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.panel.is_some() {
            return;
        }
        if let Some((x, y)) = self.page_point(e.position) {
            self.send(OwnerInput::MouseMove { x, y }, cx);
        }
    }

    fn wheel(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The panel's own scroll takes the wheel.
        if self.panel.is_some() {
            return;
        }
        let Some(fit) = self.screen.borrow().fit else {
            return;
        };
        let Some((x, y)) = fit.to_page(e.position) else {
            return;
        };
        let delta = e.delta.pixel_delta(px(WHEEL_LINE));
        let page = |d: Pixels| -f64::from(f32::from(d) / fit.scale);
        let (dx, dy) = (page(delta.x), page(delta.y));
        self.send(OwnerInput::Wheel { x, y, dx, dy }, cx);
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        // Only the key up right after the Escape that closed the panel is swallowed.
        self.escape_closed = false;
        if closes_panel(&e.keystroke) && self.close_panel(cx) {
            self.escape_closed = true;
            return;
        }
        if self.editing.is_some() {
            self.address_key(&e.keystroke, cx);
            return;
        }
        if is_cut(&e.keystroke) {
            self.cut(cx);
            return;
        }
        if let Some(input) = owner_key(&e.keystroke, true) {
            self.send(input, cx);
        }
        if e.keystroke.key == "enter" {
            self.refresh_info(cx);
        }
    }

    fn key_up(&mut self, e: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        // A cut sends its own key up, after its key down; the Escape that closed the panel
        // never went down in the page.
        let closed = closes_panel(&e.keystroke) && std::mem::take(&mut self.escape_closed);
        if self.editing.is_some() || is_cut(&e.keystroke) || closed {
            return;
        }
        if let Some(input) = owner_key(&e.keystroke, false) {
            self.send(input, cx);
        }
    }

    /// The address field takes the keys: enter goes there, escape gives up.
    fn address_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) {
        let Some(text) = self.editing.as_mut() else {
            return;
        };
        let m = key.modifiers;
        match key.key.as_str() {
            "escape" => self.editing = None,
            "enter" => {
                let typed = self.editing.take().unwrap_or_default();
                if let Some(url) = typed_url(&typed) {
                    cx.emit(BrowserViewEvent::Navigate(Navigation::Goto(url)));
                }
            }
            "backspace" if m.platform => text.clear(),
            "x" if m.platform => {
                cx.write_to_clipboard(ClipboardItem::new_string(std::mem::take(text)));
            }
            "backspace" => {
                text.pop();
            }
            _ if m.control || m.platform || m.function => return,
            _ => match key.key_char.as_deref() {
                Some(typed) if !typed.chars().any(char::is_control) => text.push_str(typed),
                _ => return,
            },
        }
        cx.emit(BrowserViewEvent::Changed);
    }

    /// `cmd-c`: the page's selected text to the system clipboard.
    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = &self.editing {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            return;
        }
        self.queue(Step::Copy, cx);
    }

    /// `cmd-x`: as `cmd-c`, then the cut in the page.
    fn cut(&mut self, cx: &mut Context<Self>) {
        self.queue(Step::Cut, cx);
    }

    /// `cmd-v`: the clipboard's text, typed at once into the page or the address field.
    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if let Some(field) = self.editing.as_mut() {
            field.push_str(text.lines().next().unwrap_or_default());
            cx.emit(BrowserViewEvent::Changed);
            return;
        }
        self.send(OwnerInput::Text(text), cx);
    }

    /// Paints the frame waiting, or the one on screen, fitted in `bounds`; the image it
    /// replaces leaves the atlas, and the frame is acknowledged once painted.
    fn paint(
        screen: &RefCell<Screen>,
        view: &WeakEntity<BrowserView>,
        bounds: gpui::Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut screen = screen.borrow_mut();
        let scale = window.scale_factor();
        let device = |side: Pixels| (f32::from(side) * scale).round().max(1.) as u32;
        let canvas = (device(bounds.size.width), device(bounds.size.height));
        if screen.canvas != Some(canvas) {
            screen.canvas = Some(canvas);
            let view = view.clone();
            cx.defer(move |cx| {
                let _ = view.update(cx, |view, cx| view.resized(canvas, cx));
            });
        }
        let drawn = screen
            .waiting
            .next
            .as_ref()
            .map(|next| next.page)
            .or(screen.shown.as_ref().map(|(_, page)| *page));
        let frame = drawn.map(|page| {
            let placed = fit(page, bounds);
            gpui::Bounds::new(
                gpui::point(
                    placed.origin.x - bounds.origin.x,
                    placed.origin.y - bounds.origin.y,
                ),
                placed.size,
            )
        });
        if screen.frame != frame {
            // The overlay follows the frame on the next render.
            screen.frame = frame;
            let view = view.clone();
            cx.defer(move |cx| {
                let _ = view.update(cx, |_, cx| cx.notify());
            });
        }
        if let Some((next, skipped)) = screen.waiting.take() {
            let placed = fit(next.page, bounds);
            let _ = window.paint_image(
                placed.bounds(),
                Corners::default(),
                next.image.clone(),
                0,
                false,
            );
            screen.added += 1;
            screen.fit = Some(placed);
            if let Some((old, _)) = screen.shown.replace((next.image, next.page)) {
                cx.drop_image(old, Some(window));
                screen.dropped += 1;
            }
            for (browser, frame) in skipped {
                ack_off_thread(browser, frame, cx);
            }
            ack_off_thread(next.browser, next.frame, cx);
            return;
        }
        if let Some((image, page)) = &screen.shown {
            let placed = fit(*page, bounds);
            let _ =
                window.paint_image(placed.bounds(), Corners::default(), image.clone(), 0, false);
            screen.fit = Some(placed);
        }
    }
}

impl Render for BrowserView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::current(cx);
        let mono = cx
            .try_global::<sh1ft_term::Appearance>()
            .map(|a| a.font_family.clone());
        let frame = self.screen.borrow().frame;
        let over = frame.map(|frame| {
            paint::frame_overlay(
                &self.overlay,
                frame,
                self.control_caps.as_deref(),
                mono.clone(),
                &c,
                cx,
            )
        });
        let panel = self
            .panel
            .as_ref()
            .map(|panel| paint::bug_panel(panel, frame, mono.clone(), &c, cx));
        let o = &self.overlay;
        let strip = (!o.history_chips.is_empty() || !o.bug_chips.is_empty())
            .then(|| paint::history_strip(o, mono, &c, cx));
        let screen = self.screen.clone();
        let view = cx.entity().downgrade();
        let empty = screen.borrow().shown.is_none() && screen.borrow().waiting.next.is_none();
        let note: Option<SharedString> = empty.then(|| {
            if self.browser.is_some() {
                "Loading…".into()
            } else {
                "Starting the browser…".into()
            }
        });
        div()
            .id("browser")
            .debug_selector(|| "browser-body".into())
            .track_focus(&self.focus)
            .key_context("Browser")
            .size_full()
            .relative()
            .bg(c.card)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_action(cx.listener(|view, _: &sh1ft_term::Copy, _, cx| view.copy(cx)))
            .on_action(cx.listener(|view, _: &sh1ft_term::Paste, _, cx| view.paste(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(|| "browser-page".into())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, cx| {
                                BrowserView::paint(&screen, &view, bounds, window, cx);
                            },
                        )
                        .size_full(),
                    )
                    .children(over)
                    .children(note.map(|note| {
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(theme::TEXT_BODY))
                            .text_color(c.muted)
                            .child(note)
                    }))
                    .children(panel),
            )
            .children(strip)
    }
}

/// How long a frame waits before the page's title and address are read again: `None` reads
/// them now, else the rest of `INFO_EVERY` since the last read.
fn info_wait(last: Option<Instant>, now: Instant) -> Option<Duration> {
    let since = now.saturating_duration_since(last?);
    INFO_EVERY.checked_sub(since).filter(|left| !left.is_zero())
}

/// A bare Escape: it closes the bug panel while one is open.
fn closes_panel(key: &Keystroke) -> bool {
    let m = key.modifiers;
    key.key == "escape" && !(m.platform || m.control || m.alt || m.shift || m.function)
}

/// `cmd-x` alone: the cut that goes through the system clipboard.
fn is_cut(key: &Keystroke) -> bool {
    let m = key.modifiers;
    key.key.eq_ignore_ascii_case("x") && m.platform && !m.shift && !m.alt && !m.control
}

/// Acknowledges a painted (or skipped) frame off the UI thread.
fn ack_off_thread(browser: Arc<Browser>, frame: i64, cx: &App) {
    cx.background_executor()
        .spawn(async move { browser.page().ack(frame) })
        .detach();
}

/// A frame's JPEG as an image the atlas takes, and the page size it shows; `None` when it is
/// not an image.
fn decode(
    frame: Frame,
    to_image: impl FnOnce(&gpui::Image) -> anyhow::Result<Arc<RenderImage>>,
) -> Option<(Arc<RenderImage>, Size<f64>)> {
    let image = to_image(&gpui::Image::from_bytes(ImageFormat::Jpeg, frame.jpeg)).ok()?;
    let pixels = image.size(0);
    let page = if frame.page_width > 0. && frame.page_height > 0. {
        size(frame.page_width, frame.page_height)
    } else {
        size(f64::from(pixels.width.0), f64::from(pixels.height.0))
    };
    Some((image, page))
}

/// Queues `step` behind the queued ones. A mouse move right behind a queued one replaces it,
/// and a wheel right behind a queued one adds its deltas to it at the newer point: trackpad
/// momentum sends one call to the page, not one an event.
fn enqueue(queue: &mut VecDeque<Step>, step: Step) {
    match (queue.back_mut(), step) {
        (
            Some(Step::Input(last @ OwnerInput::MouseMove { .. })),
            Step::Input(next @ OwnerInput::MouseMove { .. }),
        ) => *last = next,
        (
            Some(Step::Input(OwnerInput::Wheel { x, y, dx, dy })),
            Step::Input(OwnerInput::Wheel {
                x: nx,
                y: ny,
                dx: ndx,
                dy: ndy,
            }),
        ) => {
            (*x, *y) = (nx, ny);
            *dx += ndx;
            *dy += ndy;
        }
        (_, step) => queue.push_back(step),
    }
}

/// The page point a button comes up at: the one under `at`, else, while the page holds that
/// button down, the nearest on the frame's edge, so a drag that leaves the frame still ends.
fn release_point(fit: Option<Fit>, at: gpui::Point<Pixels>, held: bool) -> Option<(f64, f64)> {
    let fit = fit?;
    fit.to_page(at)
        .or_else(|| held.then(|| fit.clamp_to_page(at)).flatten())
}

fn page_button(button: MouseButton) -> Option<PageButton> {
    match button {
        MouseButton::Left => Some(PageButton::Left),
        MouseButton::Right => Some(PageButton::Right),
        MouseButton::Middle => Some(PageButton::Middle),
        MouseButton::Navigate(_) => None,
    }
}

/// A key as the page gets it: its DOM `key` and `code`, the text it types (none with Ctrl or
/// Cmd held), and CDP's modifier bits. `None` for a modifier alone.
pub(crate) fn owner_key(keystroke: &Keystroke, down: bool) -> Option<OwnerInput> {
    let m = keystroke.modifiers;
    let modifiers = u8::from(m.alt)
        | u8::from(m.control) << 1
        | u8::from(m.platform) << 2
        | u8::from(m.shift) << 3;
    let named = |key: &str, code: &str, text: Option<&str>| {
        (key.to_owned(), code.to_owned(), text.map(str::to_owned))
    };
    let (key, code, text) = match keystroke.key.as_str() {
        "shift" | "control" | "alt" | "platform" | "function" | "capslock" => return None,
        "enter" => named("Enter", "Enter", Some("\r")),
        "tab" => named("Tab", "Tab", None),
        "backspace" => named("Backspace", "Backspace", None),
        "delete" => named("Delete", "Delete", None),
        "escape" => named("Escape", "Escape", None),
        "space" => named(" ", "Space", Some(" ")),
        "left" => named("ArrowLeft", "ArrowLeft", None),
        "right" => named("ArrowRight", "ArrowRight", None),
        "up" => named("ArrowUp", "ArrowUp", None),
        "down" => named("ArrowDown", "ArrowDown", None),
        "home" => named("Home", "Home", None),
        "end" => named("End", "End", None),
        "pageup" => named("PageUp", "PageUp", None),
        "pagedown" => named("PageDown", "PageDown", None),
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
            let name = f.to_uppercase();
            named(&name, &name, None)
        }
        key => {
            let typed = keystroke.key_char.as_deref().unwrap_or(key);
            let code = match key.as_bytes() {
                [b] if b.is_ascii_alphabetic() => format!("Key{}", key.to_ascii_uppercase()),
                [b] if b.is_ascii_digit() => format!("Digit{key}"),
                _ => String::new(),
            };
            (typed.to_owned(), code, Some(typed.to_owned()))
        }
    };
    let text = text.filter(|_| down && !(m.control || m.platform));
    Some(OwnerInput::Key {
        down,
        key,
        code,
        text,
        modifiers,
    })
}

/// The address the owner typed, as a URL: one without a scheme is `https`, but for this machine
/// (`localhost`, `127.0.0.1`, `[::1]` as the whole host), which is `http`. Only `http`,
/// `https` and `about:blank` are followed: `None` for another scheme, or when blank.
pub(crate) fn typed_url(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower == "about:blank" {
        return Some(typed.to_owned());
    }
    if has_scheme(typed) {
        return None;
    }
    let local = ["localhost", "127.0.0.1", "[::1]"].contains(&typed_host(&lower));
    let scheme = if local { "http" } else { "https" };
    Some(format!("{scheme}://{typed}"))
}

/// Whether `typed` starts with a scheme (`file:`, `javascript:`...) rather than a host and
/// maybe its port (`localhost:3000`).
fn has_scheme(typed: &str) -> bool {
    let Some((scheme, rest)) = typed.split_once(':') else {
        return false;
    };
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let port = rest
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    is_scheme && !port
}

/// The host of an address typed without a scheme: up to its port, path, query or fragment; an
/// IPv6 literal with its brackets.
fn typed_host(typed: &str) -> &str {
    if typed.starts_with('[') {
        return typed.find(']').map_or(typed, |end| &typed[..=end]);
    }
    typed.split([':', '/', '?', '#']).next().unwrap_or(typed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(text: &str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    #[test]
    fn a_frame_soon_after_a_read_reads_again_once_the_time_is_up() {
        let now = Instant::now();
        assert_eq!(info_wait(None, now), None, "never read: read now");
        let read = now - Duration::from_millis(100);
        assert_eq!(info_wait(Some(read), now), Some(Duration::from_millis(400)));
        assert_eq!(info_wait(Some(now - INFO_EVERY), now), None);
        assert_eq!(info_wait(Some(now - Duration::from_secs(3)), now), None);
    }

    #[test]
    fn a_long_title_and_address_are_cut_on_a_char_boundary() {
        let title = "é".repeat(600);
        let cut = capped(&title, TITLE_MAX);
        assert_eq!(cut.chars().count(), TITLE_MAX);
        assert!(title.starts_with(&cut));
        // Chromium gives addresses percent-encoded: ASCII, a char a byte.
        let url = format!("https://h.test/{}", "%E2%82%AC".repeat(1000));
        let cut = capped(&url, URL_MAX);
        assert_eq!(cut.len(), URL_MAX);
        assert!(url.starts_with(&cut));
        assert_eq!(capped("court", TITLE_MAX), "court");
    }

    /// Frames are numbers here; a skipped one keeps only its id, as its acknowledgment.
    fn waiting(frames: &[i64]) -> Waiting<i64, i64> {
        let mut waiting = Waiting::default();
        for &frame in frames {
            waiting.put(frame, |f| f * 10);
        }
        waiting
    }

    #[test]
    fn a_frame_replaced_before_the_paint_is_not_acknowledged_yet() {
        let mut held = waiting(&[1, 2, 3]);
        assert_eq!(held.next, Some(3));
        assert_eq!(
            held.take(),
            Some((3, vec![10, 20])),
            "acknowledged with the paint"
        );
        assert_eq!(held.take(), None);
        let mut ended = waiting(&[4, 5]);
        assert_eq!(
            ended.drain(|f| f * 10),
            [40, 50],
            "the end acknowledges every one"
        );
        assert_eq!(ended.take(), None);
    }

    fn key_of(input: Option<OwnerInput>) -> (String, String, Option<String>, u8) {
        match input {
            Some(OwnerInput::Key {
                key,
                code,
                text,
                modifiers,
                ..
            }) => (key, code, text, modifiers),
            other => panic!("not a key: {other:?}"),
        }
    }

    #[test]
    fn a_letter_types_its_character() {
        let mut a = stroke("shift-a");
        a.key_char = Some("A".into());
        assert_eq!(
            key_of(owner_key(&a, true)),
            ("A".into(), "KeyA".into(), Some("A".into()), 8)
        );
        assert_eq!(
            key_of(owner_key(&a, false)).2,
            None,
            "a key up types nothing"
        );
    }

    #[test]
    fn named_keys_take_their_dom_names() {
        assert_eq!(
            key_of(owner_key(&stroke("enter"), true)),
            ("Enter".into(), "Enter".into(), Some("\r".into()), 0)
        );
        assert_eq!(
            key_of(owner_key(&stroke("left"), true)),
            ("ArrowLeft".into(), "ArrowLeft".into(), None, 0)
        );
        assert_eq!(key_of(owner_key(&stroke("f5"), true)).0, "F5");
        assert_eq!(owner_key(&stroke("shift"), true), None);
    }

    #[test]
    fn cmd_keys_type_nothing_and_say_meta() {
        let mut copy = stroke("cmd-a");
        copy.key_char = Some("a".into());
        assert_eq!(
            key_of(owner_key(&copy, true)),
            ("a".into(), "KeyA".into(), None, 4)
        );
        let mut redo = stroke("cmd-shift-z");
        redo.key_char = Some("Z".into());
        assert_eq!(key_of(owner_key(&redo, true)).3, 12);
    }

    #[test]
    fn a_typed_address_gets_a_scheme() {
        assert_eq!(
            typed_url("brumelonde.example/chambres").as_deref(),
            Some("https://brumelonde.example/chambres")
        );
        assert_eq!(
            typed_url("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            typed_url(" http://127.0.0.1:8080/ ").as_deref(),
            Some("http://127.0.0.1:8080/")
        );
        assert_eq!(typed_url("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(typed_url("  "), None);
        assert_eq!(
            typed_url("[::1]:8080/").as_deref(),
            Some("http://[::1]:8080/")
        );
        assert_eq!(
            typed_url("brumelonde.example:8443/x").as_deref(),
            Some("https://brumelonde.example:8443/x")
        );
    }

    #[test]
    fn only_this_machine_gets_plain_http() {
        assert_eq!(
            typed_url("localhost.attacker.example/").as_deref(),
            Some("https://localhost.attacker.example/")
        );
        assert_eq!(
            typed_url("127.0.0.1.brumelonde.example").as_deref(),
            Some("https://127.0.0.1.brumelonde.example")
        );
        assert_eq!(
            typed_url("localhostbrumelonde.example").as_deref(),
            Some("https://localhostbrumelonde.example")
        );
        assert_eq!(typed_url("localhost").as_deref(), Some("http://localhost"));
        assert_eq!(
            typed_url("localhost/chambres").as_deref(),
            Some("http://localhost/chambres")
        );
        assert_eq!(
            typed_url("127.0.0.1:3000").as_deref(),
            Some("http://127.0.0.1:3000")
        );
    }

    #[test]
    fn only_web_addresses_are_followed() {
        assert_eq!(
            typed_url("HTTPS://brumelonde.example/").as_deref(),
            Some("HTTPS://brumelonde.example/")
        );
        for refused in [
            "file:///etc/passwd",
            "chrome://settings",
            "javascript://%0aalert(1)",
            "javascript:alert(1)",
            "data:text/html,<p>Brumelonde</p>",
            "about:config",
            "view-source:https://brumelonde.example/",
            "mailto:accueil@brumelonde.example",
        ] {
            assert_eq!(typed_url(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_release_outside_the_frame_lands_on_its_edge_while_held() {
        let fit = super::super::fit(
            gpui::size(1280., 800.),
            gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(640.), px(600.))),
        );
        let fit = Some(fit);
        let inside = gpui::point(px(320.), px(300.));
        let below = gpui::point(px(-40.), px(900.));
        assert_eq!(release_point(fit, inside, false), Some((640., 400.)));
        assert_eq!(release_point(fit, below, true), Some((0., 800.)));
        assert_eq!(release_point(fit, below, false), None, "no button held");
        assert_eq!(release_point(None, below, true), None, "no frame yet");
    }

    fn wheel(x: f64, dx: f64, dy: f64) -> Step {
        Step::Input(OwnerInput::Wheel { x, y: 0., dx, dy })
    }

    fn inputs(queue: &VecDeque<Step>) -> Vec<OwnerInput> {
        queue
            .iter()
            .map(|s| match s {
                Step::Input(input) => input.clone(),
                Step::Copy | Step::Cut => panic!("not an input"),
            })
            .collect()
    }

    #[test]
    fn queued_moves_and_wheels_are_coalesced() {
        let mut queue = VecDeque::new();
        enqueue(
            &mut queue,
            Step::Input(OwnerInput::MouseMove { x: 1., y: 1. }),
        );
        enqueue(
            &mut queue,
            Step::Input(OwnerInput::MouseMove { x: 2., y: 2. }),
        );
        enqueue(&mut queue, wheel(3., 0., 10.));
        enqueue(&mut queue, wheel(4., 1., 15.));
        enqueue(&mut queue, wheel(5., -1., 5.));
        enqueue(&mut queue, Step::Copy);
        enqueue(&mut queue, wheel(6., 0., 1.));
        let Some(Step::Copy) = queue.remove(2) else {
            panic!("the copy stays in order");
        };
        assert_eq!(
            inputs(&queue),
            [
                OwnerInput::MouseMove { x: 2., y: 2. },
                OwnerInput::Wheel {
                    x: 5.,
                    y: 0.,
                    dx: 0.,
                    dy: 30.
                },
                OwnerInput::Wheel {
                    x: 6.,
                    y: 0.,
                    dx: 0.,
                    dy: 1.
                },
            ]
        );
    }
}
