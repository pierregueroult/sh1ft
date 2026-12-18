//! The task list: what needs you and the shells on top, what works and what has settled at the
//! bottom, one row per task.

use std::path::PathBuf;

use gpui::{
    AnyElement, BoxShadow, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    canvas, div, point, prelude::*, px,
};

use super::{
    ATTENTION, HEADER_PAD_X, RowBounds, SETTLED, SHELLS, SidebarMotion, WORKING, folding, header,
    header_row, icon, is_open, opens_by_default,
};
use crate::keymap::KeymapView;
use crate::layout::Rect;
use crate::panes::{Ghost, RowDrag};
use crate::sections::{self, AgentIcon, RowState, TaskRow, TaskSections};
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarPrefs, Workspace};

/// A row's padding above and below; its sides take `theme::ROW_INSET`.
const ROW_PAD_Y: f32 = 8.;
/// The space between the agent's tile and the row's lines, and between two lines.
const ROW_GAP: f32 = 10.;
const LINE_GAP: f32 = 3.;
/// The agent's tile, and the icon on it.
const TILE: f32 = 24.;
const TILE_ICON: f32 = 14.;
/// The space between a section's rows.
const ROWS_GAP: f32 = 2.;
/// A task row's height before one is measured.
const ROW_GUESS: f32 = 64.;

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

/// What an empty section says under its header. The agent sections stay when empty, so the
/// user sees there is nothing; Shells goes.
fn empty_text(key: &str) -> Option<&'static str> {
    match key {
        ATTENTION => Some("Nothing needs you"),
        WORKING => Some("No agent working"),
        SETTLED => Some("Nothing settled"),
        _ => None,
    }
}

/// The line a section shows under its header: its empty text, while it has no task and is open.
fn empty_shown(key: &str, ids: &[u64], shown: bool) -> Option<&'static str> {
    empty_text(key).filter(|_| ids.is_empty() && shown)
}

/// Whether a section is drawn: with tasks, or empty when it says so.
fn listed(key: &str, ids: &[u64]) -> bool {
    !ids.is_empty() || empty_text(key).is_some()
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

/// The top list and the bottom list, each one element per section: its header and rows; the
/// rows show their key caps when `caps`.
pub(super) fn tasks(
    ws: &Workspace,
    open: &SidebarPrefs,
    keymap: &KeymapView,
    caps: bool,
    motion: &SidebarMotion,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let rows_measured = &motion.rows;
    // Rows share one height: a measured one sizes a fold, else a close guess.
    let row_h = rows_measured
        .borrow()
        .values()
        .next()
        .map_or(ROW_GUESS, |r| r.h);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let now = crate::workspace::now_ms();
    let mono = cx
        .try_global::<sh1ft_term::Appearance>()
        .map(|a| a.font_family.clone());
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    for (key, label, ids) in sections(&sections::task_sections(ws)) {
        if !listed(key, ids) {
            continue;
        }
        let shown = shown(open, key);
        // A fold playing: a closing section keeps its rows until they are clipped away.
        let fold = folds(key)
            .then(|| folding(motion.folds, key, motion.now))
            .flatten();
        let turn = match fold {
            Some((opening, t)) if opening => t,
            Some((_, t)) => 1. - t,
            None if shown => 1.,
            None => 0.,
        };
        let mut items = vec![if folds(key) {
            header(key.into(), label.into(), ids.len(), turn, c, cx).into_any_element()
        } else {
            top_header(label, ids.len(), c).into_any_element()
        }];
        if let Some(text) = empty_shown(key, ids, shown) {
            items.push(empty_line(key, text, c).into_any_element());
        }
        let mut rows = Vec::new();
        for &id in ids.iter().filter(|_| shown || fold.is_some()) {
            let Some(tab) = ws.tabs.iter().find(|t| t.id == id) else {
                continue;
            };
            let mut row = sections::task_row(ws, tab, now, home.as_deref(), keymap);
            if !caps {
                row.key = None;
            }
            // The finished agent whose diff the row opens.
            let done = sections::agent_pane(ws, tab)
                .filter(|p| p.status.as_ref().is_some_and(|s| s.state == "done"))
                .map(|p| p.address.clone());
            let measure = rows_measured.clone();
            let selected = ws.selected == Some(id);
            rows.push(
                task_row(id, row, selected, done, mono.clone(), c, cx)
                    .child(measured(id, measure))
                    .into_any_element(),
            );
        }
        if fold.is_some() && !rows.is_empty() {
            let n = rows.len() as f32;
            let full = n * row_h + (n - 1.) * ROWS_GAP;
            items.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(ROWS_GAP))
                    .overflow_hidden()
                    .max_h(px(full * turn))
                    .opacity(turn)
                    .children(rows)
                    .into_any_element(),
            );
        } else {
            items.extend(rows);
        }
        let out = if folds(key) { &mut bottom } else { &mut top };
        out.push(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(ROWS_GAP))
                .children(items)
                .into_any_element(),
        );
    }
    (top, bottom)
}

/// A top section's header: its label and count, always open.
fn top_header(label: &'static str, count: usize, c: &Chrome) -> impl IntoElement {
    header_row(label, count, c)
}

/// The muted line under an empty section's header, inset as the header's label.
fn empty_line(key: &'static str, text: &'static str, c: &Chrome) -> impl IntoElement {
    div()
        .debug_selector(move || format!("empty-{key}"))
        .flex_none()
        .px(px(HEADER_PAD_X))
        .text_size(px(theme::TEXT_SM))
        .text_color(c.muted)
        .child(text)
}

/// A task's row: its agent's tile on the left; then its project, state and key; its title; where
/// it works and one fact.
fn task_row(
    id: u64,
    row: TaskRow,
    selected: bool,
    done: Option<String>,
    mono: Option<SharedString>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> gpui::Stateful<gpui::Div> {
    let state_color = match row.state_kind {
        RowState::Waiting => c.attention,
        RowState::Done => c.success,
        RowState::Failed => c.danger,
        RowState::Quiet => c.muted,
    };
    let hover = c.hover;
    div()
        .id(("task", id))
        .relative()
        .flex_none()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(ROW_GAP))
        .px(px(theme::ROW_INSET))
        .py(px(ROW_PAD_Y))
        .rounded(px(theme::RADIUS))
        .when(selected, |card| {
            card.bg(c.card).shadow(vec![BoxShadow {
                color: c.shadow,
                offset: point(px(0.), px(1.)),
                blur_radius: px(1.),
                spread_radius: px(0.),
            }])
        })
        .when(!selected, |card| card.hover(move |s| s.bg(hover)))
        .cursor_pointer()
        .on_click(cx.listener(move |w, _, window, cx| w.select_tab(id, window, cx)))
        // Another task's row drags into the split; a click still selects it.
        .when(!selected, |card| {
            let (glyph, title, c) = (
                row.agent_icon.path(),
                SharedString::from(row.title.clone()),
                *c,
            );
            card.on_drag(RowDrag { task: id }, move |_, at, _, cx| {
                cx.new(|_| Ghost {
                    icon: glyph,
                    title: title.clone(),
                    at,
                    c,
                })
            })
        })
        .child(agent_tile(row.agent_icon, c))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(LINE_GAP))
                .child(
                    line()
                        .text_size(px(theme::TEXT_SM))
                        .text_color(c.muted)
                        .child(
                            div()
                                .flex_none()
                                .size(px(theme::PROJECT_DOT))
                                .rounded_full()
                                .bg(c.tint(&row.project_key)),
                        )
                        .child(text(row.repo))
                        .when(!row.state.is_empty(), |l| {
                            l.child(div().flex_none().text_color(state_color).child(row.state))
                        })
                        .children(row.key.map(|key| theme::kbd(&key, KbdSize::Small, c))),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(theme::TEXT_BODY))
                        .text_color(c.text)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(row.title),
                )
                .child(
                    line()
                        .text_size(px(theme::TEXT_XS))
                        .text_color(c.muted)
                        .child(place(row.place, mono))
                        .children(row.fact.map(|fact| div().flex_none().child(fact)))
                        .children(done.map(|address| diff_control(address, id, c, cx))),
                ),
        )
}

/// Records a row's bounds at each prepaint, for the folds.
fn measured(id: u64, rows: RowBounds) -> impl IntoElement {
    canvas(
        move |b, _, _| {
            let r = Rect {
                x: b.origin.x.into(),
                y: b.origin.y.into(),
                w: b.size.width.into(),
                h: b.size.height.into(),
            };
            rows.borrow_mut().insert(id, r);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// The agent's icon on a `raised` tile, a shell's terminal without one.
fn agent_tile(agent: AgentIcon, c: &Chrome) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(TILE))
        .rounded(px(theme::CHIP_RADIUS))
        .bg(c.raised)
        .child(icon(agent.path(), TILE_ICON, agent.color(c)))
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

    use super::{drawn, empty_shown, folds, listed, sections, shown};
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
        // The settled agent has run a turn: idle before one, it would still need you.
        for state in ["working", "idle"] {
            ws.apply(&CoreEvent::Status {
                terminal: "settled".into(),
                status: Some(Status {
                    state: state.into(),
                    app: "claude-code".into(),
                    ..Status::default()
                }),
            });
        }
        ws
    }

    /// The rows `tasks` pushes, walked as it walks them: a section left out draws nothing, a
    /// folded one only its header.
    fn rendered_rows(ws: &Workspace, open: &SidebarPrefs) -> Vec<u64> {
        let mut rows = Vec::new();
        for (key, _, ids) in sections(&task_sections(ws)) {
            if !listed(key, ids) || !shown(open, key) {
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

    /// The sections `tasks` draws and the line each empty one shows, walked as it walks them.
    fn drawn_sections(
        ws: &Workspace,
        open: &SidebarPrefs,
    ) -> Vec<(&'static str, Option<&'static str>)> {
        sections(&task_sections(ws))
            .into_iter()
            .filter(|(key, _, ids)| listed(key, ids))
            .map(|(key, _, ids)| (key, empty_shown(key, ids, shown(open, key))))
            .collect()
    }

    #[test]
    fn the_agent_sections_stay_when_empty() {
        let open = SidebarPrefs::default();
        assert_eq!(
            drawn_sections(&Workspace::default(), &open),
            [
                (ATTENTION, Some("Nothing needs you")),
                (WORKING, Some("No agent working")),
                (SETTLED, None),
            ],
            "shells go when empty; settled starts folded, so its header only"
        );
        let mut unfolded = SidebarPrefs::default();
        unfolded.toggle(SETTLED, opens_by_default(SETTLED));
        assert_eq!(
            drawn_sections(&Workspace::default(), &unfolded).last(),
            Some(&(SETTLED, Some("Nothing settled"))),
            "an open empty settled says so"
        );
        let mut folded = SidebarPrefs::default();
        folded.toggle(WORKING, opens_by_default(WORKING));
        assert_eq!(
            drawn_sections(&Workspace::default(), &folded),
            [
                (ATTENTION, Some("Nothing needs you")),
                (WORKING, None),
                (SETTLED, None)
            ],
            "a folded section keeps its header only"
        );
    }

    #[test]
    fn a_section_with_tasks_shows_no_empty_line() {
        let ws = four_tasks();
        assert_eq!(
            drawn_sections(&ws, &SidebarPrefs::default()),
            [
                (ATTENTION, None),
                (SHELLS, None),
                (WORKING, None),
                (SETTLED, None),
            ]
        );
    }
}
