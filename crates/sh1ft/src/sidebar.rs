//! The task list: a native GPUI column on the window's fill, one row per task, sorted by what
//! the task needs from you.

use gpui::{
    Context, FontWeight, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px,
};

use crate::awake::Mode;
use crate::keymap::KeymapView;
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarPrefs, Workspace};

mod tasks;

pub(crate) use tasks::drawn;

pub(crate) const WIDTH: f32 = 272.;
/// The content's padding at the top, under the traffic lights' band.
const PAD_TOP: f32 = 14.;
/// The space between two sections.
const SECTION_GAP: f32 = 16.;
/// A section header's padding: on its sides, and under its label.
const HEADER_PAD_X: f32 = 8.;
const HEADER_PAD_BOTTOM: f32 = 6.;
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
    /// Keep Awake's mode, and whether it holds sleep off now.
    pub awake: (Mode, bool),
    /// The keys the rows and "New task" show.
    pub keymap: &'a KeymapView,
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
/// An icon's size in the footer.
const ICON: f32 = 14.;

pub(crate) fn sidebar(input: SidebarInput, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let c = theme::current(cx);
    let SidebarInput {
        workspace,
        open,
        notice,
        awake,
        keymap,
    } = input;
    let (top, bottom) = tasks::tasks(workspace, open, keymap, &c, cx);
    let docked = !bottom.is_empty();
    // What needs you and the shells scroll at the top; what works and has settled is docked at
    // the bottom, under a hairline above "New task", and scrolls on its own when it grows.
    let top = list("list", top).flex_shrink();
    let bottom = list("docked", bottom).flex_shrink();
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
    div()
        .id("sidebar")
        .flex_none()
        .w(px(WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .text_size(px(theme::TEXT_BODY))
        // The traffic lights sit in this band, the app's name right of them; the window drags
        // from it.
        .child(
            div()
                .relative()
                .flex_none()
                .h(px(theme::TRAFFIC_BAND))
                .child(brand(&c)),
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
                        .child(footer(awake, keymap, &c, cx)),
                ),
        )
}

/// "sh1ft" right of the traffic lights, centered on them. A row, so a logo mark can go before
/// the name.
fn brand(c: &Chrome) -> impl IntoElement {
    div()
        .absolute()
        .left(px(theme::TRAFFIC_LIGHTS_RIGHT + theme::BRAND_GAP))
        .top(px(theme::TRAFFIC_LIGHTS_MIDDLE - theme::BRAND_ROW / 2.))
        .h(px(theme::BRAND_ROW))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .debug_selector(|| "brand-name".into())
                .whitespace_nowrap()
                .text_size(px(theme::TEXT_BODY))
                .line_height(px(theme::BRAND_ROW))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child("sh1ft"),
        )
}

/// A column of sections that scrolls when it runs out of room.
fn list(id: &'static str, items: Vec<gpui::AnyElement>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(SECTION_GAP))
        .overflow_y_scroll()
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
        .pb(px(HEADER_PAD_BOTTOM))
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
    open: bool,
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

pub(super) fn chevron(open: bool, color: Hsla) -> impl IntoElement {
    icon(
        if open {
            "icons/caret-down.svg"
        } else {
            "icons/caret-right.svg"
        },
        12.,
        color,
    )
}

/// The new task button, as Dia's: an icon and a label, flush left.
fn footer(
    awake: (Mode, bool),
    keymap: &KeymapView,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .gap(px(DOCK_GAP))
        .child(new_tab(keymap.action_caps("new_tab"), c, cx))
        .child(keep_awake(awake, c, cx))
}

/// A cup: muted when Off, plain in Auto with a dot while it holds, accent when On.
fn keep_awake(
    (mode, holding): (Mode, bool),
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let color = match mode {
        Mode::Off => c.muted,
        Mode::Auto => c.text,
        Mode::On => c.accent,
    };
    let label = mode.label();
    div()
        .id("keep-awake")
        .relative()
        .flex_none()
        .size(px(ROW))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS))
        .hover(|s| s.bg(c.hover))
        .cursor_pointer()
        .tooltip(move |_, cx| cx.new(|_| Tooltip(label)).into())
        .on_click(cx.listener(|w, _, window, cx| w.cycle_awake(window, cx)))
        .child(icon("icons/coffee.svg", ICON, color))
        .when(mode == Mode::Auto && holding, |b| {
            b.child(
                div()
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .size(px(5.))
                    .rounded_full()
                    .bg(c.accent),
            )
        })
}

/// The text a hovered control shows.
struct Tooltip(&'static str);

impl gpui::Render for Tooltip {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::current(cx);
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(theme::RADIUS))
            .bg(c.window)
            .border_1()
            .border_color(c.hairline)
            .text_size(px(theme::TEXT_XS))
            .text_color(c.text)
            .child(self.0)
    }
}

/// "New task", with the caps of the key that runs it.
fn new_tab(
    caps: Option<Vec<String>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    div().flex_1().child(
        div()
            .id("new-tab")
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
            .children(caps.map(|caps| theme::kbd(&caps, KbdSize::Small, c))),
    )
}

#[cfg(test)]
mod tests {
    use super::urgent;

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
