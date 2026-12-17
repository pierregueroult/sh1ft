//! The task list: what needs you and the shells on top, what works and what has settled at the
//! bottom, one row per task.

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px,
};

use super::{ATTENTION, SETTLED, SHELLS, WORKING, header, is_open, opens_by_default};
use crate::keymap::KeymapView;
use crate::sections::{self, RowState, TaskRow, TaskSections};
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarPrefs, Workspace};

/// The sections in drawn order: key, label, their tasks.
fn sections(s: &TaskSections) -> [(&'static str, &'static str, &[u64]); 4] {
    [
        (ATTENTION, "Needs you", &s.attention),
        (SHELLS, "Shells", &s.shells),
        (WORKING, "Working", &s.working),
        (SETTLED, "Settled", &s.settled),
    ]
}

/// Whether a section folds: only the two docked at the bottom.
fn folds(key: &str) -> bool {
    key == WORKING || key == SETTLED
}

/// Whether a section's rows show: always at the top, as last toggled at the bottom.
fn shown(open: &SidebarPrefs, key: &str) -> bool {
    !folds(key) || is_open(open, key, opens_by_default(key))
}

/// The tasks the sidebar draws, in order: the top sections, then the bottom ones left open.
pub(crate) fn drawn(ws: &Workspace, open: &SidebarPrefs) -> Vec<u64> {
    sections(&sections::task_sections(ws))
        .into_iter()
        .filter(|(key, _, _)| shown(open, key))
        .flat_map(|(_, _, ids)| ids.iter().copied())
        .collect()
}

/// The top list and the bottom list, each its headers and rows.
pub(super) fn tasks(
    ws: &Workspace,
    open: &SidebarPrefs,
    keymap: &KeymapView,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let now = crate::workspace::now_ms();
    let mono = cx
        .try_global::<sh1ft_term::Appearance>()
        .map(|a| a.font_family.clone());
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    for (key, label, ids) in sections(&sections::task_sections(ws)) {
        if ids.is_empty() {
            continue;
        }
        let shown = shown(open, key);
        let out = if folds(key) { &mut bottom } else { &mut top };
        out.push(if folds(key) {
            header(key.into(), label.into(), ids.len(), shown, c, cx).into_any_element()
        } else {
            top_header(label, ids.len(), c).into_any_element()
        });
        if !shown {
            continue;
        }
        for &id in ids {
            let Some(tab) = ws.tabs.iter().find(|t| t.id == id) else {
                continue;
            };
            let row = sections::task_row(ws, tab, now, home.as_deref(), keymap);
            // The finished agent whose diff the row opens.
            let done = sections::agent_pane(ws, tab)
                .filter(|p| p.status.as_ref().is_some_and(|s| s.state == "done"))
                .map(|p| p.address.clone());
            let selected = ws.selected == Some(id);
            out.push(task_row(id, row, selected, done, mono.clone(), c, cx).into_any_element());
        }
    }
    (top, bottom)
}

/// A top section's header: its label and count, always open.
fn top_header(label: &'static str, count: usize, c: &Chrome) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .mt(px(4.))
        .px(px(theme::ROW_INSET))
        .text_size(px(theme::TEXT_XS))
        .text_color(c.muted)
        .child(div().flex_1().child(label))
        .child(count.to_string())
}

/// A task as T3 Code draws a thread: its repository, state and key; its title; where it works,
/// one fact and whose agent it is.
fn task_row(
    id: u64,
    row: TaskRow,
    selected: bool,
    done: Option<String>,
    mono: Option<SharedString>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let state_color = match row.state_kind {
        RowState::Waiting => c.status(Some("blocked")),
        RowState::Done => c.added(),
        RowState::Failed => c.removed(),
        RowState::Quiet => c.muted,
    };
    let hover = c.hover;
    div()
        .id(("task", id))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(theme::RADIUS + 3.))
        .when(selected, |card| card.bg(c.raised))
        .when(!selected, |card| card.hover(move |s| s.bg(hover)))
        .cursor_pointer()
        .on_click(cx.listener(move |w, _, window, cx| w.select_tab(id, window, cx)))
        .child(
            line()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(text(row.repo))
                .when(!row.state.is_empty(), |l| {
                    l.child(div().flex_none().text_color(state_color).child(row.state))
                })
                .children(done.map(|address| diff_control(address, id, c, cx)))
                .children(row.key.map(|key| theme::kbd(&key, KbdSize::Small, c))),
        )
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.text)
                .font_weight(FontWeight::MEDIUM)
                .child(row.title),
        )
        .child(
            line()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(place(row.place, mono))
                .children(row.fact.map(|fact| div().flex_none().child(fact)))
                .children(row.agent.map(|agent| div().flex_none().child(agent))),
        )
}

/// The branch or folder, in the terminal's font, cut short to leave room for the rest.
fn place(content: String, mono: Option<SharedString>) -> impl IntoElement {
    let place = text(content);
    match mono {
        Some(family) => place.font_family(family),
        None => place,
    }
}

/// The "diff" label on a finished agent's row: opens its diff pane.
fn diff_control(
    address: String,
    id: u64,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    div()
        .id(("task-diff", id))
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

/// A row's line: items in a row, the leading text taking the room.
fn line() -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(18.))
}

/// Text that takes the room left and cuts itself short.
fn text(content: String) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(content)
}

#[cfg(test)]
mod tests {
    use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

    use super::{drawn, folds, sections, shown};
    use crate::sections::task_sections;
    use crate::sidebar::{ATTENTION, SETTLED, SHELLS, WORKING, opens_by_default};
    use crate::workspace::{SidebarPrefs, Workspace};

    #[test]
    fn only_the_bottom_sections_fold() {
        assert!(!folds(ATTENTION));
        assert!(!folds(SHELLS));
        assert!(folds(WORKING));
        assert!(folds(SETTLED));
    }

    /// One task per terminal: a settled agent, a shell, a working agent, a blocked one.
    fn four_tasks() -> Workspace {
        let terminal = |address: &str, state: Option<&str>| TerminalInfo {
            address: address.into(),
            state: "live".into(),
            status: state.map(|s| Status {
                state: s.into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        };
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("settled", Some("idle")),
            terminal("shell", None),
            terminal("working", Some("working")),
            terminal("blocked", Some("blocked")),
        ]));
        ws
    }

    /// The rows `tasks` pushes, walked as it walks them: a section with no task draws nothing, a
    /// folded one only its header.
    fn rendered_rows(ws: &Workspace, open: &SidebarPrefs) -> Vec<u64> {
        let mut rows = Vec::new();
        for (key, _, ids) in sections(&task_sections(ws)) {
            if ids.is_empty() || !shown(open, key) {
                continue;
            }
            rows.extend(ids.iter().filter(|id| ws.tabs.iter().any(|t| t.id == **id)));
        }
        rows
    }

    #[test]
    fn drawn_rows_match_the_list_with_settled_folded() {
        let ws = four_tasks();
        let id = |i: usize| ws.tabs[i].id;
        let folded = SidebarPrefs::default();
        assert!(!opens_by_default(SETTLED), "settled starts folded");
        let expected = vec![id(3), id(1), id(2)];
        assert_eq!(drawn(&ws, &folded), expected, "needs you, shells, working");
        assert_eq!(rendered_rows(&ws, &folded), expected);

        let mut open = SidebarPrefs::default();
        open.toggle(SETTLED, opens_by_default(SETTLED));
        let expected = vec![id(3), id(1), id(2), id(0)];
        assert_eq!(drawn(&ws, &open), expected, "settled last once opened");
        assert_eq!(rendered_rows(&ws, &open), expected);
    }
}
