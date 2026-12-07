//! The tab list: a native GPUI column, one row per terminal with its title and agent status.

use gpui::{Context, Hsla, IntoElement, ParentElement, Styled, div, prelude::*, px, rgb};

use crate::window::WorkspaceWindow;
use crate::workspace::{Workspace, display_title};

pub(crate) const WIDTH: f32 = 220.;

/// The dot of a status: color, and whether it is hollow (no status reported).
pub(crate) fn status_dot(state: Option<&str>) -> (Hsla, bool) {
    let color = |hex: u32| -> Hsla { rgb(hex).into() };
    match state {
        Some("idle") => (color(0x8a8f98), false),
        Some("working") => (color(0x4c9df3), false),
        Some("done") => (color(0x4fb35f), false),
        Some("blocked") => (color(0xe5913b), false),
        Some("error") => (color(0xe0525a), false),
        _ => (color(0x5c6370), true),
    }
}

pub(crate) fn sidebar(
    workspace: &Workspace,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let rows = workspace.tabs.iter().enumerate().map(|(i, tab)| {
        let selected = workspace.selected.as_deref() == Some(tab.address.as_str());
        let status = tab.status.as_ref();
        let (dot, hollow) = status_dot(status.map(|s| s.state.as_str()));
        let needs_you = status
            .filter(|s| s.state == "blocked")
            .map(|s| s.kind.clone().unwrap_or_else(|| "needs you".into()));
        let address = tab.address.clone();
        let mark = div().size(px(8.)).rounded_full().flex_none();
        let mark = if hollow {
            mark.border_1().border_color(dot)
        } else {
            mark.bg(dot)
        };
        div()
            .id(("tab", i))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .rounded_md()
            .when(selected, |row| row.bg(rgb(0x2c313a)))
            .hover(|row| row.bg(rgb(0x262a31)))
            .cursor_pointer()
            .on_click(cx.listener(move |w, _, window, cx| w.select_address(&address, window, cx)))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(display_title(tab, None)),
            )
            .children(needs_you.map(|kind| div().flex_none().text_xs().text_color(dot).child(kind)))
    });
    div()
        .id("sidebar")
        .flex_none()
        .w(px(WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .overflow_y_scroll()
        .bg(rgb(0x181a1f))
        .border_r_1()
        .border_color(rgb(0x2c313a))
        .text_sm()
        .children(rows)
}

#[cfg(test)]
mod tests {
    use super::status_dot;

    #[test]
    fn each_status_has_its_dot() {
        let states = ["idle", "working", "done", "blocked", "error"];
        let colors: Vec<_> = states.iter().map(|s| status_dot(Some(s))).collect();
        assert!(colors.iter().all(|(_, hollow)| !hollow));
        for (i, a) in colors.iter().enumerate() {
            for b in &colors[i + 1..] {
                assert_ne!(a.0, b.0, "two states share a color");
            }
        }
        assert!(status_dot(None).1, "no status: hollow");
    }
}
