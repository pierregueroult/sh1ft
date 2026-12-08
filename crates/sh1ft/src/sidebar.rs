//! The tab list: a native GPUI column on the terminal's own glass, one row per tab with its
//! status, title, and controls that show on hover only.

use gpui::{Context, IntoElement, ParentElement, Styled, div, prelude::*, px};

use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::{Workspace, display_title};

pub(crate) const WIDTH: f32 = 220.;

/// Order of urgency, most first.
#[allow(dead_code, reason = "a tab holds one pane until splits land")]
const URGENCY: [&str; 5] = ["blocked", "error", "working", "done", "idle"];

/// The most urgent state among a tab's panes.
#[allow(dead_code, reason = "a tab holds one pane until splits land")]
pub(crate) fn urgent<'a>(states: impl Iterator<Item = Option<&'a str>>) -> Option<&'a str> {
    states
        .flatten()
        .filter_map(|s| URGENCY.iter().position(|u| *u == s).map(|rank| (rank, s)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, s)| s)
}

/// Opacity of the working dot at each pulse step: down and back up.
pub(crate) const PULSE_STEPS: [f32; 4] = [1., 0.7, 0.4, 0.7];

fn dot(c: &Chrome, state: Option<&str>, pulse: Option<usize>) -> impl IntoElement {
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

/// `pulse`: the working dots' step, None when they hold still.
pub(crate) fn sidebar(
    workspace: &Workspace,
    pulse: Option<usize>,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let c = theme::current(cx);
    let rows = workspace.tabs.iter().enumerate().map(|(i, tab)| {
        let selected = workspace.selected.as_deref() == Some(tab.address.as_str());
        let status = tab.status.as_ref();
        let state = status.map(|s| s.state.as_str());
        let needs_you = status
            .filter(|s| s.state == "blocked")
            .map(|s| s.kind.clone().unwrap_or_else(|| "needs you".into()));
        let select = tab.address.clone();
        let close = tab.address.clone();
        let group = format!("tab-{i}");
        div()
            .id(("tab", i))
            .group(group.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(theme::ROW_INSET))
            .rounded(px(theme::RADIUS))
            .text_color(if selected { c.text } else { c.muted })
            .when(selected, |row| row.bg(c.selected))
            .hover(|row| row.bg(if selected { c.selected } else { c.hover }))
            .cursor_pointer()
            .on_click(cx.listener(move |w, _, window, cx| w.select_address(&select, window, cx)))
            .child(dot(&c, state, pulse.filter(|_| state == Some("working"))))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(display_title(tab, None)),
            )
            .children(needs_you.map(|kind| theme::chip(kind, c.status(Some("blocked")))))
            .child(
                div()
                    .id(("close", i))
                    .flex_none()
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme::CHIP_RADIUS))
                    .text_size(px(theme::TEXT_BODY))
                    .text_color(c.muted)
                    .opacity(0.)
                    .group_hover(group, |s| s.opacity(1.))
                    .hover(|s| s.bg(c.hover).text_color(c.text))
                    .on_click(cx.listener(move |w, _, _, cx| {
                        cx.stop_propagation();
                        w.close_address(&close, cx);
                    }))
                    .child("×"),
            )
    });
    div()
        .id("sidebar")
        .flex_none()
        .w(px(WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .bg(c.glass)
        .border_r_1()
        .border_color(c.hairline)
        .text_size(px(theme::TEXT_BODY))
        // The traffic lights sit in this band; the window drags from it.
        .child(div().flex_none().h(px(theme::HEADER)))
        .child(
            div()
                .id("tabs")
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(theme::SIDEBAR_INSET))
                .overflow_y_scroll()
                .children(rows),
        )
        .child(
            div().flex_none().p(px(theme::SIDEBAR_INSET)).child(
                div()
                    .id("new-tab")
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme::RADIUS))
                    .text_color(c.muted)
                    .hover(|s| s.bg(c.hover).text_color(c.text))
                    .cursor_pointer()
                    .on_click(cx.listener(|w, _, window, cx| w.run_shell(window, cx)))
                    .child("+"),
            ),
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
