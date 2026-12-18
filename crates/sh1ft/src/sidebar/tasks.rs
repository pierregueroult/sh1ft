//! The task list: what needs you and the shells on top, what works and what has settled at the
//! bottom, one row per task.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, BoxShadow, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled,
    canvas, div, point, prelude::*, px,
};

use super::{
    ATTENTION, HEADER_PAD_X, RowBounds, SETTLED, SHELLS, SidebarMotion, WORKING, folding, header,
    header_row, icon, is_open, opens_by_default,
};
use crate::diff::review::sanitize;
use crate::keymap::KeymapView;
use crate::layout::Rect;
use crate::panes::{Ghost, RowDrag};
use crate::sections::{
    self, AgentIcon, Chip, ChipState, RowState, TaskChildren, TaskRow, TaskSections,
};
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{Pane, SidebarPrefs, Workspace, display_title};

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
/// A task row's height before it is measured, children block left out.
const ROW_GUESS: f32 = 64.;

/// The child agents a row lists before it folds the rest into `+ N more`.
const AGENT_LINES: usize = 3;
/// What the row's lines leave of the sidebar's width: its insets, the row's, the tile and the
/// gap beside it.
const LINES_INSET: f32 = 2. * theme::SIDEBAR_INSET + 2. * theme::ROW_INSET + TILE + ROW_GAP;
/// A chip, as its width is told before drawing: its padding on each side, its glyph with the
/// gap after it (one [`CHIP_GAP`]), each character of its label at the small text's average advance, the gap
/// between two chips, and the `+N` that ends a folded line.
const CHIP_PAD_X: f32 = 5.;
const CHIP_GLYPH: f32 = 12.;
const CHIP_CHAR: f32 = 6.;
const CHIP_GAP: f32 = 4.;
const CHIP_MORE: f32 = 28.;
/// A chip's label past this many characters is cut short.
const CHIP_LABEL_MAX: usize = 16;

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
#[expect(
    clippy::too_many_arguments,
    reason = "the sidebar's inputs, each read once"
)]
pub(super) fn tasks(
    ws: &Workspace,
    open: &SidebarPrefs,
    keymap: &KeymapView,
    caps: bool,
    width: f32,
    motion: &SidebarMotion,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let rows_measured = &motion.rows;
    // A row's children block makes rows differ in height: a fold sums each row's own measured
    // height, and guesses only for a row not measured yet.
    let row_h = |id: u64| {
        rows_measured
            .borrow()
            .get(&id)
            .map_or(ROW_GUESS, |r| r.h)
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let now = crate::workspace::now_ms();
    let mono = cx
        .try_global::<sh1ft_term::Appearance>()
        .map(|a| a.font_family.clone());
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    // Read once for every row: asking per task walks every terminal each time.
    let children = ws.children_by_task();
    for (key, label, ids) in sections(&sections::task_sections_in(ws, &children)) {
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
        let mut full = 0.;
        for &id in ids.iter().filter(|_| shown || fold.is_some()) {
            let Some(tab) = ws.tabs.iter().find(|t| t.id == id) else {
                continue;
            };
            let kids = sections::kids(&children, tab);
            let mut row = sections::task_row_in(ws, tab, kids, now, home.as_deref(), keymap);
            if !caps {
                row.key = None;
            }
            // The finished agent whose diff the row opens.
            let done = sections::agent_pane(ws, tab)
                .filter(|p| p.status.as_ref().is_some_and(|s| s.state == "done"))
                .map(|p| p.address.clone());
            let measure = rows_measured.clone();
            let selected = ws.selected == Some(id);
            let family = sections::task_children(kids);
            let under = children_block(&family, now, width, c, cx);
            full += row_h(id);
            rows.push(
                task_row(id, row, selected, done, under, mono.clone(), c, cx)
                    .child(measured(id, measure))
                    .into_any_element(),
            );
        }
        if fold.is_some() && !rows.is_empty() {
            let full = full + (rows.len() - 1) as f32 * ROWS_GAP;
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
#[expect(
    clippy::too_many_arguments,
    reason = "a row's parts, each read once by the caller's loop"
)]
fn task_row(
    id: u64,
    row: TaskRow,
    selected: bool,
    done: Option<String>,
    children: Option<AnyElement>,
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
                )
                .children(children),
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

/// What a row lists of its children under its lines, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ChildLine {
    /// A live child agent's line, by its address.
    Agent(String),
    /// The live child agents past [`AGENT_LINES`].
    More(usize),
    /// The child agents whose program ended.
    Done(usize),
}

/// The lines a row lists for its child agents: the most urgent [`AGENT_LINES`], then how many
/// more live ones, then how many ended.
pub(super) fn child_lines(children: &TaskChildren) -> Vec<ChildLine> {
    let mut out: Vec<ChildLine> = children
        .agents
        .iter()
        .take(AGENT_LINES)
        .map(|p| ChildLine::Agent(p.address.clone()))
        .collect();
    let more = children.agents.len().saturating_sub(AGENT_LINES);
    if more > 0 {
        out.push(ChildLine::More(more));
    }
    if children.done > 0 {
        out.push(ChildLine::Done(children.done));
    }
    out
}

/// A label from the terminal (a title, a program's name) on one line: without its control
/// characters, a tab read as a space.
fn clean(label: &str) -> String {
    sanitize(label).replace('\t', " ")
}

/// A chip's label as drawn: [`clean`], cut short past [`CHIP_LABEL_MAX`] characters.
fn chip_label(label: &str) -> String {
    let label = clean(label);
    match label.char_indices().nth(CHIP_LABEL_MAX) {
        Some((cut, _)) => format!("{}…", &label[..cut]),
        None => label,
    }
}

fn chip_width(chip: &Chip) -> f32 {
    let chars = chip_label(&chip.label).chars().count() as f32;
    2. * CHIP_PAD_X + CHIP_GLYPH + chars * CHIP_CHAR
}

/// How many of `chips` fit on one line in a sidebar `width` wide, and how many fold into the
/// `+N` that ends it.
pub(super) fn chips_shown(chips: &[Chip], width: f32) -> (usize, usize) {
    let room = width - LINES_INSET;
    let widths: Vec<f32> = chips.iter().map(chip_width).collect();
    let gaps = CHIP_GAP * widths.len().saturating_sub(1) as f32;
    if widths.iter().sum::<f32>() + gaps <= room {
        return (chips.len(), 0);
    }
    let mut used = CHIP_MORE;
    let mut shown = 0;
    for w in widths {
        used += CHIP_GAP + w;
        if used > room {
            break;
        }
        shown += 1;
    }
    (shown, chips.len() - shown)
}

/// A child agent's line, as drawn: `<agent> · <title>` on the left, `<state> <age>` on the
/// right, in the attention colour while it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgentLine {
    pub name: String,
    pub state: String,
    pub waiting: bool,
}

pub(super) fn agent_line(pane: &Pane, now_ms: u64) -> AgentLine {
    let status = pane.status.as_ref();
    let agent = status
        .map(|s| s.app.as_str())
        .or(pane.program.as_deref())
        .map(sections::agent_name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Agent".into());
    let title = status
        .map(|s| s.title.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| display_title(pane, None));
    let age = pane
        .since
        .map(|since| sections::age(Duration::from_millis(now_ms.saturating_sub(since))));
    let state = [status.map(sections::state_label), age]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    AgentLine {
        name: clean(&format!("{agent} · {title}")),
        state,
        waiting: sections::hidden_child_waits(pane),
    }
}

/// What a row shows under its lines for its children no pane shows: its agent lines, then one
/// line of chips for its commands. None without any.
fn children_block(
    children: &TaskChildren,
    now_ms: u64,
    width: f32,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Option<AnyElement> {
    let lines = child_lines(children);
    if lines.is_empty() && children.commands.is_empty() {
        return None;
    }
    let mut items: Vec<AnyElement> = Vec::new();
    for line in lines {
        items.push(match line {
            ChildLine::Agent(address) => {
                let Some(pane) = children.agents.iter().find(|p| p.address == address) else {
                    continue;
                };
                agent_row(pane, now_ms, c, cx).into_any_element()
            }
            ChildLine::More(n) => {
                // A click opens the first agent the lines left out.
                let first = children.agents.get(AGENT_LINES).map(|p| p.address.clone());
                fold_line("child-more", format!("+ {n} more"), first, c, cx).into_any_element()
            }
            ChildLine::Done(n) => {
                fold_line("child-done", format!("+ {n} done"), None, c, cx).into_any_element()
            }
        });
    }
    if !children.commands.is_empty() {
        items.push(chip_line(&children.commands, width, c, cx).into_any_element());
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(LINE_GAP))
            .text_size(px(theme::TEXT_XS))
            .text_color(c.muted)
            .children(items)
            .into_any_element(),
    )
}

/// A click that opens child `address` beside its parent, and leaves the row's own click alone.
fn opens_child(
    address: String,
    cx: &mut Context<WorkspaceWindow>,
) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(move |w, _, window, cx| {
        cx.stop_propagation();
        w.open_child(&address, window, cx);
    })
}

/// `↳ <agent> · <title>`, then its state and age.
fn agent_row(
    pane: &Pane,
    now_ms: u64,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let line_text = agent_line(pane, now_ms);
    let state_color = if line_text.waiting {
        c.attention
    } else {
        c.muted
    };
    let hover = c.hover;
    line()
        .id(SharedString::from(format!("child:{}", pane.address)))
        .px(px(4.))
        .rounded(px(4.))
        .hover(move |s| s.bg(hover))
        .cursor_pointer()
        .on_click(opens_child(pane.address.clone(), cx))
        .child(div().flex_none().child("↳"))
        .child(text(line_text.name).text_color(c.text))
        .when(!line_text.state.is_empty(), |l| {
            l.child(
                div()
                    .flex_none()
                    .text_color(state_color)
                    .child(line_text.state),
            )
        })
}

/// `+ N more`, opening `opens` on a click, or `+ N done`.
fn fold_line(
    id: &'static str,
    label: String,
    opens: Option<String>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let hover = c.hover;
    let line = line().id(id).px(px(4.)).rounded(px(4.)).child(label);
    match opens {
        Some(address) => line
            .hover(move |s| s.bg(hover))
            .cursor_pointer()
            .on_click(opens_child(address, cx)),
        None => line,
    }
}

/// One line of chips, `●` running, `✓` succeeded, `✗` failed, then `+N` past what fits.
fn chip_line(
    chips: &[Chip],
    width: f32,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let (shown, more) = chips_shown(chips, width);
    let drawn: Vec<AnyElement> = chips
        .iter()
        .take(shown)
        .map(|chip| command_chip(chip, c, cx).into_any_element())
        .collect();
    line()
        .gap(px(CHIP_GAP))
        .overflow_hidden()
        .children(drawn)
        .when(more > 0, |l| {
            l.child(div().flex_none().child(format!("+{more}")))
        })
}

fn command_chip(chip: &Chip, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let (glyph, color) = match chip.state {
        ChipState::Running => ("●", c.muted),
        ChipState::Succeeded => ("✓", c.muted),
        ChipState::Failed => ("✗", c.danger),
    };
    let hover = c.hover;
    let running = chip.state == ChipState::Running;
    div()
        .id(SharedString::from(format!("chip:{}", chip.address)))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(CHIP_GAP))
        .px(px(CHIP_PAD_X))
        .rounded(px(4.))
        .bg(c.raised)
        .text_color(color)
        .child(glyph)
        .child(chip_label(&chip.label))
        // A finished command has nothing left to show.
        .when(running, |d| {
            d.hover(move |s| s.bg(hover))
                .cursor_pointer()
                .on_click(opens_child(chip.address.clone(), cx))
        })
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

    use super::{
        ChildLine, agent_line, child_lines, chips_shown, drawn, empty_shown, folds, listed,
        sections, shown,
    };
    use crate::sections::{Chip, ChipState, task_children, task_sections};
    use crate::sidebar::{ATTENTION, SETTLED, SHELLS, WORKING, opens_by_default};
    use crate::theme::SIDEBAR_WIDTH;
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

    /// `address`, started from `parent`, a Claude Code agent in `state`.
    fn child_agent(address: &str, parent: &str, state: &str) -> CoreEvent {
        CoreEvent::Created(TerminalInfo {
            address: address.into(),
            state: "live".into(),
            parent: Some(parent.into()),
            die_with_parent: true,
            status: Some(Status {
                state: state.into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        })
    }

    #[test]
    fn child_lines_show_at_most_three_agents() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        for address in ["b", "c", "d", "e", "f", "g", "h"] {
            ws.apply(&child_agent(address, "a", "working"));
        }
        for address in ["g", "h"] {
            ws.apply(&CoreEvent::Finished {
                terminal: address.into(),
                exit_code: Some(0),
            });
        }
        let children = task_children(&ws.children_of(ws.tabs[0].id));
        assert_eq!(
            child_lines(&children),
            [
                ChildLine::Agent("b".into()),
                ChildLine::Agent("c".into()),
                ChildLine::Agent("d".into()),
                ChildLine::More(2),
                ChildLine::Done(2),
            ]
        );
        // Few agents and none done: no fold line.
        let mut few = Workspace::default();
        few.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        few.apply(&child_agent("b", "a", "blocked"));
        let children = task_children(&few.children_of(few.tabs[0].id));
        assert_eq!(child_lines(&children), [ChildLine::Agent("b".into())]);
        assert!(child_lines(&task_children(&[])).is_empty());
    }

    fn chip(label: &str) -> Chip {
        Chip {
            address: label.into(),
            label: label.into(),
            state: ChipState::Running,
        }
    }

    #[test]
    fn chips_fold_past_the_width() {
        let six: Vec<Chip> = ["cargo", "pnpm", "build", "test", "lint", "serve"]
            .into_iter()
            .map(chip)
            .collect();
        assert_eq!(chips_shown(&six, SIDEBAR_WIDTH), (3, 3));
        assert_eq!(chips_shown(&six[..3], SIDEBAR_WIDTH), (3, 0), "all fit");
        assert_eq!(
            chips_shown(&six, 420.),
            (6, 0),
            "a wider sidebar shows them all"
        );
        let (shown, more) = chips_shown(&six, 220.);
        assert_eq!(shown + more, 6);
        assert!(shown < 3, "{shown}");
        assert_eq!(chips_shown(&[], SIDEBAR_WIDTH), (0, 0));
        // A label longer than the line is cut short, never dropped for a lone chip.
        assert_eq!(
            chips_shown(&[chip(&"x".repeat(200))], SIDEBAR_WIDTH),
            (1, 0)
        );
    }

    #[test]
    fn an_agent_line_strips_what_the_terminal_sent() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        let CoreEvent::Created(mut info) = child_agent("b", "a", "blocked") else {
            unreachable!()
        };
        info.status_ms = Some(1_000);
        if let Some(status) = info.status.as_mut() {
            status.title = "fix\u{1b}[31m the\u{7}\u{9b} build".into();
        }
        ws.apply(&CoreEvent::Created(info));
        let line = agent_line(ws.pane("b").unwrap(), 1_000 + 3 * 60_000);
        assert_eq!(line.name, "Claude Code · fix[31m the build");
        assert_eq!(line.state, "Needs you 3m");
        assert!(line.waiting);
        ws.apply(&child_agent("c", "a", "working"));
        let line = agent_line(ws.pane("c").unwrap(), 0);
        assert_eq!(line.name, "Claude Code · c");
        assert!(!line.waiting);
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
