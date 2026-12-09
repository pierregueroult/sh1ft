//! The tab list: a native GPUI column on the terminal's own glass, one row per tab with its
//! status, title, and controls that show on hover only.

use gpui::{Context, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use crate::awake::Mode;
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarMode, SidebarPrefs, Workspace};

mod agents;
mod pins;
mod terminals;

pub(crate) const WIDTH: f32 = 220.;

/// Order of urgency, most first.
const URGENCY: [&str; 5] = ["blocked", "error", "working", "done", "idle"];

/// The most urgent state among a tab's panes.
pub(crate) fn urgent<'a>(states: impl Iterator<Item = Option<&'a str>>) -> Option<&'a str> {
    states
        .flatten()
        .filter_map(|s| URGENCY.iter().position(|u| *u == s).map(|rank| (rank, s)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, s)| s)
}

/// Opacity of the working dot at each pulse step: down and back up.
pub(crate) const PULSE_STEPS: [f32; 4] = [1., 0.7, 0.4, 0.7];

pub(super) fn dot(c: &Chrome, state: Option<&str>, pulse: Option<usize>) -> impl IntoElement {
    let color = c.status(state);
    let mark = div().size(px(8.)).rounded_full().flex_none();
    let mark = match state {
        Some(_) => mark.bg(color),
        // No status reported: a hollow ring.
        None => mark.border_1().border_color(color),
    };
    match pulse {
        Some(step) => mark.opacity(PULSE_STEPS[step % PULSE_STEPS.len()]),
        None => mark,
    }
}

/// What the sidebar draws from the window: the workspace, which sections and folders are open,
/// the working dots' step (None when they hold still), and the window's one-line notice with
/// whether a click opens the config problems.
pub(crate) struct SidebarInput<'a> {
    pub workspace: &'a Workspace,
    pub open: &'a SidebarPrefs,
    pub pulse: Option<usize>,
    pub notice: Option<(SharedString, bool)>,
    /// Keep Awake's mode, and whether it holds sleep off now.
    pub awake: (Mode, bool),
}

/// Whether a section or folder is open: as last toggled, else `default`.
pub(crate) fn is_open(open: &SidebarPrefs, key: &str, default: bool) -> bool {
    open.is_open(key, default)
}

/// The settled agents start folded; everything else, open.
pub(crate) fn opens_by_default(key: &str) -> bool {
    key != SETTLED
}

const ATTENTION: &str = "section:attention";
const WORKING: &str = "section:working";
const SETTLED: &str = "section:settled";

/// Every row's height.
const ROW: f32 = 32.;
/// The icon column: folder icons, and the status dots, centered in it.
const ICON: f32 = 14.;

pub(crate) fn sidebar(input: SidebarInput, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let c = theme::current(cx);
    let SidebarInput {
        workspace,
        open,
        pulse,
        notice,
        awake,
    } = input;
    let mode = workspace.sidebar.mode;
    let list = div()
        .id("list")
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(theme::SIDEBAR_INSET))
        .pb(px(theme::SIDEBAR_INSET))
        .overflow_y_scroll();
    let list = match mode {
        SidebarMode::Terminals => {
            list.children(terminals::terminals(workspace, open, pulse, &c, cx))
        }
        SidebarMode::Agents => list.children(agents::agents(workspace, open, pulse, &c, cx)),
    };
    let notice = notice.map(|(text, problems)| {
        div()
            .id("notice")
            .mx(px(theme::SIDEBAR_INSET))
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
        // The traffic lights sit in this band; the window drags from it.
        .child(div().flex_none().h(px(theme::TRAFFIC_BAND)))
        .children(pins::pins(workspace, &c, cx))
        .child(switch(mode, &c, cx))
        .child(list)
        .children(notice)
        .child(footer(awake, &c, cx))
}

/// Two segments, as shadcn's tabs: a muted track, the active one raised.
fn switch(mode: SidebarMode, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let segment = |id: &'static str, label: &'static str, this: SidebarMode| {
        let active = mode == this;
        div()
            .id(id)
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS - 2.))
            .text_size(px(theme::TEXT_XS))
            .text_color(if active { c.text } else { c.muted })
            .when(active, |s| s.bg(c.selected))
            .when(!active, |s| {
                s.cursor_pointer().hover(|s| s.text_color(c.text)).on_click(
                    cx.listener(move |w, _, window, cx| w.set_sidebar_mode(this, window, cx)),
                )
            })
            .child(label)
    };
    div()
        .flex_none()
        .px(px(theme::SIDEBAR_INSET))
        .pb(px(8.))
        .child(
            div()
                .h(px(28.))
                .p(px(2.))
                .flex()
                .flex_row()
                .gap(px(2.))
                .rounded(px(theme::RADIUS))
                .bg(c.hover)
                .child(segment(
                    "mode-terminals",
                    "Terminals",
                    SidebarMode::Terminals,
                ))
                .child(segment("mode-agents", "Agents", SidebarMode::Agents)),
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
    div()
        .id(SharedString::from(key))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .mt(px(4.))
        .px(px(theme::ROW_INSET))
        .rounded(px(theme::RADIUS))
        .text_size(px(theme::TEXT_XS))
        .text_color(c.muted)
        .cursor_pointer()
        .hover(|s| s.text_color(c.text))
        .on_click(cx.listener(move |w, _, _, cx| w.toggle_section(&toggle, cx)))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
        .child(count.to_string())
        .child(chevron(open, c.muted))
}

/// A Lucide icon from the app's assets, in `color`.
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
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-right.svg"
        },
        12.,
        color,
    )
}

/// A row's leading mark, centered in the icon column.
pub(super) fn mark(inner: impl IntoElement) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(ICON))
        .flex()
        .justify_center()
        .child(inner)
}

/// The new tab button, as Dia's: an icon and a label, flush left.
fn footer(awake: (Mode, bool), c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    div()
        .flex_none()
        .p(px(theme::SIDEBAR_INSET))
        .flex()
        .flex_row()
        .gap(px(2.))
        .child(new_tab(c, cx))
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
            .bg(c.surface)
            .border_1()
            .border_color(c.hairline)
            .text_size(px(theme::TEXT_XS))
            .text_color(c.text)
            .child(self.0)
    }
}

fn new_tab(c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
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
            .child(mark(icon("icons/plus.svg", ICON, c.muted)))
            .child("New Tab"),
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
