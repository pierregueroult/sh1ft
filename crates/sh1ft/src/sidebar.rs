//! The task list: a native GPUI column on the window's fill, one row per task, sorted by what
//! the task needs from you.

use gpui::{
    Bounds, BoxShadow, Context, CursorStyle, FontWeight, Hsla, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, SharedString, Styled, Transformation, canvas,
    div, fill, point, prelude::*, px, radians, size,
};

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use crate::keymap::KeymapView;
use crate::layout::Rect;
use crate::motion::{Arm, Tracks, Tween};
use crate::theme::{self, Chrome, KbdSize};
use crate::topbar::{SIDEBAR_BUTTON, sidebar_button};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarPrefs, Workspace};

mod tasks;
mod width;

pub(crate) use width::{Drag, clamp_width, drag_to, fit_width};

pub(crate) use tasks::drawn;

/// The content's padding at the top, under the traffic lights' band.
const PAD_TOP: f32 = 14.;
/// The space between two sections.
const SECTION_GAP: f32 = 16.;
/// A section header's padding: on its sides, and under its label.
const HEADER_PAD_X: f32 = 8.;
/// A header's padding above and below its words: equal, so a hovered header's highlight holds
/// them in its middle.
const HEADER_PAD_Y: f32 = 3.;
/// The bottom dock: room above its content, under its hairline, and between its parts.
const DOCK_PAD_TOP: f32 = 8.;
const DOCK_GAP: f32 = 4.;

/// Order of urgency, most first.
pub(crate) const URGENCY: [&str; 5] = ["blocked", "error", "working", "done", "idle"];

/// The most urgent state among a tab's panes.
pub(crate) fn urgent<'a>(states: impl Iterator<Item = Option<&'a str>>) -> Option<&'a str> {
    states
        .flatten()
        .filter_map(|s| URGENCY.iter().position(|u| *u == s).map(|rank| (rank, s)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, s)| s)
}

/// What the sidebar draws from the window: the workspace, which sections are open, and the
/// window's one-line notice with whether a click opens the config problems.
pub(crate) struct SidebarInput<'a> {
    pub workspace: &'a Workspace,
    pub open: &'a SidebarPrefs,
    pub notice: Option<(SharedString, bool)>,
    /// The keys the rows and "New task" show.
    pub keymap: &'a KeymapView,
    /// The width it draws at.
    pub width: f32,
    /// The width drawn this frame, under `width` while it slides: the rows are clipped, never
    /// laid out again.
    pub drawn: f32,
    /// The sections folding or unfolding, and the selection's highlight.
    pub motion: SidebarMotion<'a>,
}

/// Each task row's bounds in the window at the last prepaint, by its task.
pub(crate) type RowBounds = Rc<RefCell<HashMap<u64, Rect>>>;

/// What moves in the sidebar this frame.
pub(crate) struct SidebarMotion<'a> {
    /// Each section toggled lately: whether it opened, and when.
    pub folds: &'a HashMap<String, (bool, Instant)>,
    pub now: Instant,
    pub highlight: Highlight,
}

/// The selected row's card, painted under the rows so it slides from one to the next.
#[derive(Clone, Default)]
pub(crate) struct Highlight {
    /// Its rect by list, in window coordinates.
    pub tracks: Rc<RefCell<Tracks<Rect>>>,
    pub rows: RowBounds,
    pub selected: Option<u64>,
    /// Set the frame the selection changed: the card slides there.
    pub arm: Option<Arm>,
}

/// How far a section's fold is, while it plays: whether it opens, and its eased progress.
/// `None` once done, and for a section never toggled, so nothing moves at launch.
pub(crate) fn folding(
    folds: &HashMap<String, (bool, Instant)>,
    key: &str,
    now: Instant,
) -> Option<(bool, f32)> {
    let &(opening, at) = folds.get(key)?;
    (now.saturating_duration_since(at) < Arm::FOLD.dur)
        .then(|| (opening, Arm::FOLD.progress(at, now)))
}

/// Whether a section or folder is open: as last toggled, else `default`.
pub(crate) fn is_open(open: &SidebarPrefs, key: &str, default: bool) -> bool {
    open.is_open(key, default)
}

/// The settled tasks start folded; everything else, open.
pub(crate) fn opens_by_default(key: &str) -> bool {
    key != SETTLED
}

const ATTENTION: &str = "section:attention";
const SHELLS: &str = "section:shells";
const WORKING: &str = "section:working";
const SETTLED: &str = "section:settled";

/// Every row's height.
const ROW: f32 = 32.;

pub(crate) fn sidebar(input: SidebarInput, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let c = theme::current(cx);
    let SidebarInput {
        workspace,
        open,
        notice,
        keymap,
        width,
        drawn,
        motion,
    } = input;
    let highlight = motion.highlight.clone();
    // Under the default width the caps would squeeze the project name to a stub: the number
    // keys still work, and the palette shows them.
    let caps = width >= theme::SIDEBAR_WIDTH;
    let (top, bottom) = tasks::tasks(workspace, open, keymap, caps, &motion, &c, cx);
    // Measured afresh on every paint, after the folds read a row's height: a row folded away
    // leaves no bounds behind.
    motion.highlight.rows.borrow_mut().clear();
    let docked = !bottom.is_empty();
    // What needs you and the shells scroll at the top; what works and has settled is docked at
    // the bottom, under a hairline above "New task", and scrolls on its own when it grows.
    let top = list("list", top, highlight.clone(), &c).flex_shrink();
    let bottom = list("docked", bottom, highlight, &c).flex_shrink();
    let notice = notice.map(|(text, problems)| {
        div()
            .id("notice")
            .flex_none()
            .px(px(theme::ROW_INSET))
            .py(px(6.))
            .rounded(px(theme::RADIUS))
            .text_size(px(theme::TEXT_XS))
            .text_color(c.accent)
            .when(problems, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .on_click(cx.listener(|w, _, _, cx| w.show_problems(cx)))
            })
            .child(text)
    });
    // Flush on the window's fill, as shadcn's inset variant: no panel of its own.
    let sidebar = div()
        .id("sidebar")
        .debug_selector(|| "sidebar".into())
        .flex_none()
        .w(px(width))
        .h_full()
        .flex()
        .flex_col()
        .text_size(px(theme::TEXT_BODY))
        // The traffic lights sit in this band, the app's name right of them and the collapse
        // button at its end; the window drags from it.
        .child(
            div()
                .relative()
                .flex_none()
                .h(px(theme::TRAFFIC_BAND))
                .child(brand(&c))
                .child(collapse_button(
                    keymap.action_caps("toggle_sidebar"),
                    &c,
                    cx,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .pt(px(PAD_TOP))
                .px(px(theme::SIDEBAR_INSET))
                .pb(px(theme::SIDEBAR_INSET))
                .child(top)
                .child(div().flex_1())
                .child(
                    div()
                        .flex_shrink()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap(px(DOCK_GAP))
                        .pt(px(DOCK_PAD_TOP))
                        .border_t_1()
                        .border_color(c.hairline)
                        .when(docked, |dock| dock.child(bottom))
                        .children(notice)
                        .child(new_tab(keymap.action_caps("new_tab"), &c, cx)),
                ),
        );
    div()
        .flex_none()
        .w(px(drawn))
        .h_full()
        .overflow_hidden()
        .child(sidebar)
}

/// The width the sidebar is drawn at: it slides when shown or hidden, and follows the pointer at
/// once while its edge is held.
#[derive(Debug)]
pub(crate) struct Slide {
    tween: Tween<f32>,
    armed: bool,
}

impl Slide {
    pub fn new(width: f32) -> Self {
        Slide {
            tween: Tween::settled(width, Instant::now()),
            armed: false,
        }
    }

    /// The next change of width slides.
    pub fn arm(&mut self) {
        self.armed = true;
    }

    /// The width drawn this frame, for a sidebar that settles at `target`.
    pub fn draw(&mut self, target: f32, now: Instant) -> f32 {
        let arm = std::mem::take(&mut self.armed).then_some(Arm::SIDEBAR);
        self.tween.drive(target, now, arm)
    }

    pub fn running(&self, now: Instant) -> bool {
        self.tween.running(now)
    }
}

/// The drag handle's width: it sits inside the sidebar's right inset, clear of the focus ring a
/// left pane draws over the sidebar's edge, never over the main area.
const HANDLE: f32 = 6.;
/// The accent line the handle shows, hovered or held: centered in it, so a gap keeps it apart
/// from the focus ring.
const HANDLE_LINE: f32 = 2.;
/// Where the width chip sits from the pointer: right of it and below.
const CHIP_OFFSET: f32 = 12.;

/// The handle along the sidebar's right edge, under the band: drag to resize, double-click for the
/// default width. `held` keeps its line shown while dragging.
pub(crate) fn handle(
    width: f32,
    held: bool,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let accent = c.accent;
    div()
        .id("sidebar-handle")
        .debug_selector(|| "sidebar-handle".into())
        .group("sidebar-handle")
        .absolute()
        .left(px(width - theme::FOCUS_RING - HANDLE))
        .top(px(theme::TRAFFIC_BAND))
        .bottom_0()
        .w(px(HANDLE))
        .cursor(CursorStyle::ResizeLeftRight)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|w, e: &MouseDownEvent, _, cx| {
                w.start_sidebar_drag(e.position, e.click_count, cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .absolute()
                .left(px((HANDLE - HANDLE_LINE) / 2.))
                .top_0()
                .bottom_0()
                .w(px(HANDLE_LINE))
                .when(held, |line| line.bg(accent))
                .group_hover("sidebar-handle", |s| s.bg(accent)),
        )
}

/// The width a drag would leave, next to the pointer: "<n> px", or "Hide" past the threshold.
pub(crate) fn width_chip(drag: Drag, at: Point<Pixels>, c: &Chrome) -> impl IntoElement {
    let text = match drag {
        Drag::Width(width) => format!("{} px", width.round()),
        Drag::Hide => "Hide".to_owned(),
    };
    div()
        .debug_selector(|| "sidebar-width-chip".into())
        .absolute()
        .left(at.x + px(CHIP_OFFSET))
        .top(at.y + px(CHIP_OFFSET))
        .rounded(px(theme::CHIP_RADIUS))
        .bg(c.raised)
        .border_1()
        .border_color(c.hairline)
        .child(theme::chip(text, c.accent))
}

/// The room the collapse button leaves at the band's right end, with a gap before it.
const COLLAPSE_ROOM: f32 = theme::SIDEBAR_INSET + SIDEBAR_BUTTON + theme::BRAND_NAME_GAP;

/// The app's tile, in its own colors, then "sh1ft", right of the traffic lights and centered
/// on them. The tile is an image, not an `svg()`: `svg()` would tint it with one color. The
/// name truncates before the collapse button; the tile never shrinks.
fn brand(c: &Chrome) -> impl IntoElement {
    div()
        .absolute()
        .left(px(theme::TRAFFIC_LIGHTS_RIGHT + theme::BRAND_GAP))
        .right(px(COLLAPSE_ROOM))
        .top(px(theme::TRAFFIC_LIGHTS_MIDDLE - theme::BRAND_TILE / 2.))
        .h(px(theme::BRAND_TILE))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::BRAND_NAME_GAP))
        .child(
            gpui::img(crate::assets::MARK)
                .debug_selector(|| "brand-mark".into())
                .flex_none()
                .size(px(theme::BRAND_TILE)),
        )
        .child(
            div()
                .debug_selector(|| "brand-name".into())
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(theme::BRAND_NAME))
                .line_height(px(theme::BRAND_TILE))
                .font_weight(FontWeight::BOLD)
                .text_color(c.text)
                .child("sh1ft"),
        )
}

/// "Hide sidebar", at the band's right end, centered on the traffic lights.
fn collapse_button(
    caps: Option<Vec<String>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    sidebar_button("sidebar-collapse", "Hide sidebar", caps, c)
        .debug_selector(|| "sidebar-collapse".into())
        .absolute()
        .right(px(theme::SIDEBAR_INSET))
        .top(px(theme::TRAFFIC_LIGHTS_MIDDLE - SIDEBAR_BUTTON / 2.))
        .on_click(cx.listener(|w, _, _, cx| w.toggle_sidebar(cx)))
}

/// A column of sections that scrolls when it runs out of room.
fn list(
    id: &'static str,
    items: Vec<gpui::AnyElement>,
    highlight: Highlight,
    c: &Chrome,
) -> gpui::Stateful<gpui::Div> {
    let (card, shadow) = (c.card, c.shadow);
    // First, so it paints under the rows; it reads their bounds from this frame's prepaint.
    let under = canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let Some(row) = highlight
                .selected
                .and_then(|id| highlight.rows.borrow().get(&id).copied())
            else {
                return;
            };
            // Only the list whose visible part holds the row draws it.
            let mask = window.content_mask().bounds;
            let mid = point(px(row.x + row.w / 2.), px(row.y + row.h / 2.));
            let mut tracks = highlight.tracks.borrow_mut();
            if !mask.contains(&mid) {
                tracks.retain(|key| key != id);
                return;
            }
            let now = Instant::now();
            let r = tracks.drive(id, row, now, highlight.arm);
            if tracks.running(now) {
                window.request_animation_frame();
            }
            let bounds = Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)));
            let radius = px(theme::RADIUS);
            window.paint_shadows(
                bounds,
                radius.into(),
                &[BoxShadow {
                    color: shadow,
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(1.),
                    spread_radius: px(0.),
                }],
            );
            window.paint_quad(fill(bounds, card).corner_radii(radius));
        },
    )
    .absolute()
    .size_full();
    div()
        .id(id)
        .relative()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(SECTION_GAP))
        .overflow_y_scroll()
        .child(under)
        .children(items)
}

/// A section header's frame: padding 0 8 6, 12 px semibold label, the count right-aligned in
/// `muted` after it.
pub(super) fn header_row(label: impl Into<SharedString>, count: usize, c: &Chrome) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(HEADER_PAD_X))
        .py(px(HEADER_PAD_Y))
        .text_size(px(theme::TEXT_SM))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child(label.into()),
        )
        .child(
            div()
                .flex_none()
                .text_color(c.muted)
                .child(count.to_string()),
        )
}

/// A foldable header: label, count, chevron.
pub(super) fn header(
    key: String,
    label: String,
    count: usize,
    open: f32,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let toggle = key.clone();
    let hover = c.hover;
    header_row(label, count, c)
        .id(SharedString::from(key))
        .rounded(px(theme::RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |w, _, _, cx| w.toggle_section(&toggle, cx)))
        .child(chevron(open, c.muted))
}

/// A Phosphor icon from the app's assets, in `color`.
pub(super) fn icon(name: &'static str, size: f32, color: Hsla) -> impl IntoElement {
    gpui::svg()
        .path(name)
        .flex_none()
        .size(px(size))
        .text_color(color)
}

/// A caret that turns from right to down as `open` goes from 0 to 1.
pub(super) fn chevron(open: f32, color: Hsla) -> impl IntoElement {
    gpui::svg()
        .path("icons/caret-right.svg")
        .flex_none()
        .size(px(12.))
        .text_color(color)
        .with_transformation(Transformation::rotate(radians(
            open * std::f32::consts::FRAC_PI_2,
        )))
}

/// "New task", as Dia's: a label flush left, with the caps of the key that runs it.
fn new_tab(
    caps: Option<Vec<String>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    div()
        .id("new-tab")
        .flex_none()
        .h(px(ROW))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(theme::ROW_INSET))
        .rounded(px(theme::RADIUS))
        .text_color(c.muted)
        .hover(|s| s.bg(c.hover).text_color(c.text))
        .cursor_pointer()
        .on_click(cx.listener(|w, _, window, cx| w.run_shell(None, window, cx)))
        .child(div().flex_1().child("+ New task"))
        .children(caps.map(|caps| theme::kbd(&caps, KbdSize::Small, c)))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use std::collections::HashMap;

    use super::{Slide, folding, urgent};

    #[test]
    fn a_fold_animates_only_right_after_its_toggle() {
        let t0 = Instant::now();
        let mut folds = HashMap::new();
        assert_eq!(folding(&folds, "working", t0), None, "never toggled: still");
        folds.insert("working".to_owned(), (true, t0));
        let (opening, t) = folding(&folds, "working", t0 + Duration::from_millis(80)).unwrap();
        assert!(opening);
        assert!(t > 0. && t < 1., "half way: {t}");
        assert_eq!(
            folding(&folds, "working", t0 + Duration::from_millis(200)),
            None
        );
        assert_eq!(folding(&folds, "settled", t0), None);
    }

    #[test]
    fn a_toggle_arms_the_sidebar_and_a_drag_does_not() {
        let t0 = Instant::now();
        let mut slide = Slide::new(240.);
        assert_eq!(slide.draw(240., t0), 240.);
        // A toggle: the width eases from where it was drawn to 0.
        slide.arm();
        assert_eq!(slide.draw(0., t0), 240.);
        let half = slide.draw(0., t0 + Duration::from_millis(100));
        assert!(half > 0. && half < 240., "still sliding: {half}");
        assert!(slide.running(t0 + Duration::from_millis(100)));
        assert_eq!(slide.draw(0., t0 + Duration::from_millis(300)), 0.);
        // A drag: every move is drawn at once.
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(slide.draw(300., t1), 300.);
        assert_eq!(slide.draw(310., t1), 310.);
        assert!(!slide.running(t1));
    }

    #[test]
    fn tab_status_is_the_most_urgent_pane() {
        let pick = |states: &[Option<&'static str>]| urgent(states.iter().copied());
        assert_eq!(
            pick(&[Some("idle"), Some("blocked"), Some("working")]),
            Some("blocked")
        );
        assert_eq!(pick(&[Some("done"), Some("error")]), Some("error"));
        assert_eq!(
            pick(&[Some("idle"), None, Some("working")]),
            Some("working")
        );
        assert_eq!(pick(&[Some("idle"), Some("done")]), Some("done"));
        assert_eq!(pick(&[None, None]), None);
        assert_eq!(pick(&[]), None);
    }
}
