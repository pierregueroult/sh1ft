//! The agents view: what needs you on top, what works and what has settled at the bottom.

use std::path::{Path, PathBuf};

use gpui::{Context, IntoElement, ParentElement, Styled, div, prelude::*, px};

use super::{
    ATTENTION, ICON, SETTLED, WORKING, dot, header, icon, is_open, mark, opens_by_default,
};
use crate::sections::{self, Section};
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::{Pane, SidebarPrefs, Workspace, display_title};

pub(super) fn agents(
    workspace: &Workspace,
    open: &SidebarPrefs,
    pulse: Option<usize>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Vec<gpui::AnyElement> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let sections = sections::agent_sections(workspace);
    if sections.iter().all(|(_, panes)| panes.is_empty()) {
        return vec![
            div()
                .pt(px(12.))
                .flex()
                .justify_center()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child("No agents running")
                .into_any_element(),
        ];
    }
    let mut out = Vec::new();
    let mut n = 0;
    for (section, panes) in sections {
        let (key, label) = match section {
            Section::Attention => (ATTENTION, "Needs you"),
            Section::Working => (WORKING, "Working"),
            Section::Settled => (SETTLED, "Settled"),
        };
        if section == Section::Working {
            // The working and settled agents sit at the bottom.
            out.push(div().flex_1().into_any_element());
        }
        if panes.is_empty() {
            continue;
        }
        let shown = is_open(open, key, opens_by_default(key));
        out.push(header(key.into(), label.into(), panes.len(), shown, c, cx).into_any_element());
        if !shown {
            continue;
        }
        for pane in panes {
            out.push(
                agent_row(workspace, pane, n, home.as_deref(), pulse, c, cx).into_any_element(),
            );
            n += 1;
        }
    }
    out
}

/// An agent as t3code draws a thread: its project and how long ago on top, its title, then
/// what it does and whose agent it is.
fn agent_row(
    workspace: &Workspace,
    pane: &Pane,
    n: usize,
    home: Option<&Path>,
    pulse: Option<usize>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let selected = workspace.focused_address() == Some(pane.address.as_str());
    let status = pane.status.as_ref();
    let state = status.map(|s| s.state.as_str());
    let settled = sections::section(status, pane.unseen) == Some(Section::Settled);
    let folder = pane
        .project
        .as_ref()
        .map(|p| sections::folder_label(Some(&p.checkout), home));
    let tint = pane
        .project
        .as_ref()
        .map_or(c.muted, |p| c.tint(&p.repo.display().to_string()));
    let title = status
        .map(|s| s.title.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| display_title(pane, None));
    let label = status.map(sections::state_label).unwrap_or_default();
    let app = status.map_or("", |s| s.app.as_str());
    let provider = sections::provider_icon(app);
    let provider_color = match provider {
        "icons/claude.svg" => CLAUDE,
        "icons/openai.svg" => c.text,
        _ => c.muted,
    };
    let now = crate::workspace::now_ms();
    let age = pane
        .since
        .map(|t| sections::age(std::time::Duration::from_millis(now.saturating_sub(t))));
    let mut hover = c.card_selected;
    hover.a = 0.6;
    let select = pane.address.clone();
    div()
        .id(("agent", n))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(theme::RADIUS + 3.))
        .bg(if selected { c.card_selected } else { c.card })
        .when(settled && !selected, |card| card.opacity(0.6))
        .hover(move |card| {
            card.bg(if selected { c.card_selected } else { hover })
                .opacity(1.)
        })
        .cursor_pointer()
        .on_click(cx.listener(move |w, _, window, cx| w.select_address(&select, window, cx)))
        .child(
            line()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .children(folder.as_ref().map(|name| {
                    let mut wash = tint;
                    wash.a = 0.2;
                    div()
                        .flex_none()
                        .size(px(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .bg(wash)
                        .text_color(tint)
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_size(px(9.))
                        .child(sections::initials(name))
                        .into_any_element()
                }))
                .child(text(folder.clone().unwrap_or_default()))
                .children(age),
        )
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.text)
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            line()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(mark(dot(
                    c,
                    state,
                    pulse.filter(|_| state == Some("working")),
                )))
                .child(text(label))
                .when(state == Some("done"), |row| {
                    row.child(diff_control(&pane.address, n, c, cx))
                })
                .child(icon(provider, ICON, provider_color)),
        )
}

/// The "diff" label on a finished agent's row: opens its diff pane.
fn diff_control(
    address: &str,
    n: usize,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let address = address.to_owned();
    div()
        .id(("agent-diff", n))
        .flex_none()
        .px(px(5.))
        .rounded(px(4.))
        .text_color(c.accent)
        .hover(|d| d.bg(c.hover))
        .cursor_pointer()
        .child("diff")
        .on_click(cx.listener(move |w, _, window, cx| {
            cx.stop_propagation();
            w.show_diff_of(&address, window, cx);
        }))
}

/// Claude's own orange.
const CLAUDE: gpui::Hsla = gpui::Hsla {
    h: 15. / 360.,
    s: 0.63,
    l: 0.6,
    a: 1.,
};

/// A card's line: items in a row, the middle text taking the room.
fn line() -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(18.))
}

/// Text that takes the room left and cuts itself short.
fn text(content: String) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(content)
}
