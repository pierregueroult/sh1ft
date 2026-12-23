//! The task list: what needs you and the shells on top, what works and what has settled at the
//! bottom, one row per task.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, BoxShadow, Context, FontWeight, ImageSource, IntoElement, ObjectFit, ParentElement,
    RenderImage, SharedString, Styled, canvas, div, img, point, prelude::*, px,
};

use super::avatar;
use super::{
    ATTENTION, HEADER_PAD_X, RowBounds, SETTLED, SHELLS, SidebarMotion, WORKING, folding, header,
    header_row, icon, is_open, opens_by_default,
};
use crate::browser::overlay::plain;
use crate::face::face_of;
use crate::keymap::KeymapView;
use crate::layout::Rect;
use crate::panes::{Ghost, RowDrag};
use crate::sections::{
    self, AgentIcon, RowState, TaskChildren, TaskRow, TaskSections, clean, provider_app,
    provider_name, short_label,
};
use crate::theme::{self, Chrome, KbdSize};
use crate::topbar::Tooltip;
use crate::window::WorkspaceWindow;
use crate::window::browsers::Gesture;
use crate::workspace::{Pane, SidebarPrefs, Workspace};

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
/// A task row's height before it is measured, its waiting and crew lines left out.
const ROW_GUESS: f32 = 64.;

/// A face in the crew, the ring that tells its state, and how much each face hides of the one
/// before it.
const FACE: f32 = 20.;
const RING: f32 = 1.5;
const FACE_OVERLAP: f32 = 6.;
/// The faces the crew shows before `+N`, in a sidebar at least the default width, and under it.
const FACES_WIDE: usize = 5;
const FACES_NARROW: usize = 3;
/// A finished agent's face.
const FADED: f32 = 0.45;
/// The open mark at a face's corner.
const OPEN_MARK: f32 = 6.;
/// The waiting line's face, with its provider's pip.
const WAIT_FACE: f32 = 18.;
/// The crew line's gap between faces and label; inside the label.
const CREW_GAP: f32 = 8.;
const WORD_GAP: f32 = 4.;
/// GPUI's default font, which the sidebar's text is set in: what the crew line measures with.
const UI_FONT: &str = ".SystemUIFont";

/// The browser's thumbnail at the end of a row's crew line, or of its title line.
const THUMB_W: f32 = 34.;
const THUMB_H: f32 = 21.;
/// The words the thumbnail's hover keeps.
const THUMB_HOVER_MAX: usize = 120;

/// What a task's row shows of its browser while an agent drives it: the page after the latest
/// agent gesture (`T`, an image in the app), and that gesture's intent (else its words), on
/// hover; then the page's bugs since its last navigation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BrowserMark<T> {
    pub thumbnail: T,
    pub hover: String,
    pub bugs: u32,
}

impl<T> BrowserMark<T> {
    /// `● 2` after the thumbnail; nothing without bugs.
    pub fn dot(&self) -> Option<String> {
        (self.bugs > 0).then(|| format!("● {}", self.bugs))
    }
}

/// The mark of a browser that `lives`, with its latest `thumbnail`, its history (oldest first)
/// and its page's `bugs`; `None` while idle: stopped, never driven by an agent, or not
/// captured yet.
pub(crate) fn browser_mark<'g, T>(
    lives: bool,
    thumbnail: Option<T>,
    history: impl DoubleEndedIterator<Item = &'g Gesture>,
    bugs: u32,
) -> Option<BrowserMark<T>> {
    let mut agents = history.rev().filter(|g| g.agent.is_some());
    let latest = agents.next().filter(|_| lives)?;
    let said = latest
        .intent
        .as_deref()
        .map(|intent| plain(intent, THUMB_HOVER_MAX))
        .filter(|intent| !intent.is_empty());
    Some(BrowserMark {
        thumbnail: thumbnail?,
        hover: said.unwrap_or_else(|| plain(&latest.words, THUMB_HOVER_MAX)),
        bugs,
    })
}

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
    browsers: &HashMap<String, BrowserMark<Arc<RenderImage>>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> (Vec<AnyElement>, Vec<AnyElement>) {
    let rows_measured = &motion.rows;
    // A row's children block makes rows differ in height: a fold sums each row's own measured
    // height, and guesses only for a row not measured yet.
    let row_h = |id: u64| rows_measured.borrow().get(&id).map_or(ROW_GUESS, |r| r.h);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let now = crate::workspace::now_ms();
    let mono = cx
        .try_global::<sh1ft_term::Appearance>()
        .map(|a| a.font_family.clone());
    let (mut top, mut bottom) = (Vec::new(), Vec::new());
    // Read once for every row: asking per task walks every terminal each time.
    let children = ws.children_by_task();
    // The key that reaches what waits, shown on a waiting line.
    let wait_caps = keymap.action_caps("next_waiting").filter(|_| caps);
    let measure = measurer(cx);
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
            let done = sections::own_agent(ws, tab)
                .filter(|p| p.status.as_ref().is_some_and(|s| s.state == "done"))
                .map(|p| p.address.clone());
            let bounds = rows_measured.clone();
            let selected = ws.selected == Some(id);
            let family = sections::task_children_in(kids, &ws.open_children(tab));
            // At the end of the crew line, else of the title line.
            let mut thumb = browsers
                .get(&tab.key)
                .map(|mark| browser_thumb(id, mark, c));
            let under = children_block(
                &family,
                width,
                wait_caps.as_deref(),
                &mut thumb,
                &measure,
                c,
                cx,
            );
            full += row_h(id);
            rows.push(
                task_row(id, row, selected, done, under, thumb, mono.clone(), c, cx)
                    .child(measured(id, bounds))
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
    thumb: Option<AnyElement>,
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
    // What the drag's ghost shows, read before the row's lines take the title.
    let (glyph, title) = (row.agent_icon.path(), row.title.clone());
    let head = div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(ROW_GAP))
        .child(agent_tile(&row, c))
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
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(theme::TEXT_BODY))
                                .text_color(c.text)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(row.title),
                        )
                        .children(thumb),
                )
                .child(
                    line()
                        .text_size(px(theme::TEXT_XS))
                        .text_color(c.muted)
                        .child(place(row.place, mono))
                        .children(row.fact.map(|fact| div().flex_none().child(fact)))
                        .children(done.map(|address| diff_control(address, id, c, cx))),
                ),
        );
    div()
        .id(("task", id))
        .relative()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(ROW_GAP / 2.))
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
            let (title, c) = (SharedString::from(title), *c);
            card.on_drag(RowDrag { task: id }, move |_, at, _, cx| {
                cx.new(|_| Ghost {
                    icon: glyph,
                    title: title.clone(),
                    at,
                    c,
                })
            })
        })
        .child(head)
        .children(children)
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

/// A child agent in the crew: its terminal and the address a click brings in front, whether
/// its program ended, whether it is open in the task's tree.
#[derive(Debug, Clone)]
pub(super) struct Member<'k> {
    pub pane: &'k Pane,
    pub address: SharedString,
    pub finished: bool,
    pub open: bool,
}

impl Member<'_> {
    /// Whether a click on its face brings it in front: a finished agent has nothing left to
    /// show, so its face takes no click and shows no pointer.
    pub fn opens(&self) -> bool {
        !self.finished
    }
}

/// What the crew line says of a task's child agents: their faces (the live ones most urgent
/// first, then the finished ones) and how many wait. Commands have no face: their panes live
/// on the task's shelf.
#[derive(Debug)]
pub(super) struct Crew<'k> {
    pub faces: Vec<Member<'k>>,
    pub waiting: usize,
}

impl Crew<'_> {
    /// `N agents`: the live ones and the finished ones.
    pub(super) fn agents(&self) -> usize {
        self.faces.len()
    }
}

pub(super) fn crew<'k, 'a: 'k>(kids: &'k TaskChildren<'a>) -> Crew<'k> {
    let member = |pane: &'a Pane| Member {
        pane,
        address: SharedString::from(pane.address.clone()),
        finished: pane.finished,
        open: kids.open.contains(&pane.address.as_str()),
    };
    Crew {
        faces: kids
            .agents
            .iter()
            .chain(&kids.done)
            .map(|p| member(p))
            .collect(),
        waiting: kids
            .agents
            .iter()
            .filter(|p| sections::child_waits(p))
            .count(),
    }
}

/// The line a row shows while a child agent out of the task's tree (on its shelf) waits: the
/// most urgent one, its name and what it asks, and how many more wait.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct WaitingLine<'k> {
    pub pane: &'k Pane,
    pub name: String,
    pub title: String,
    pub more: usize,
}

pub(super) fn waiting_line<'k>(kids: &TaskChildren<'k>) -> Option<WaitingLine<'k>> {
    let mut waiting = kids
        .agents
        .iter()
        .copied()
        .filter(|p| sections::child_waits(p) && !kids.open.contains(&p.address.as_str()));
    let pane = waiting.next()?;
    let title = pane
        .status
        .as_ref()
        .map(|s| {
            if s.title.is_empty() {
                sections::state_label(s)
            } else {
                s.title.clone()
            }
        })
        .unwrap_or_default();
    Some(WaitingLine {
        pane,
        name: child_name(pane),
        title: short_label(&title),
        more: waiting.count(),
    })
}

/// A child agent's name as the sidebar shows it: the one it was started with, else its
/// provider's, cut short.
pub(super) fn child_name(pane: &Pane) -> String {
    match pane.name.as_deref().filter(|n| !n.is_empty()) {
        Some(name) => short_label(name),
        None => short_label(&provider_name(pane)),
    }
}

/// The provider's pip for a child agent; an agent sh1ft cannot name gets `?`.
fn provider(pane: &Pane) -> AgentIcon {
    match provider_app(pane) {
        Some(app) => sections::agent_icon(Some(app)),
        None => AgentIcon::Other,
    }
}

/// What hovering a face says: name, provider, state and age.
fn face_tip(pane: &Pane, now_ms: u64) -> String {
    let state = if pane.finished {
        "Ended".to_owned()
    } else {
        pane.status
            .as_ref()
            .map_or_else(|| "Starting".into(), sections::state_label)
    };
    let age = pane
        .since
        .map(|since| sections::age(Duration::from_millis(now_ms.saturating_sub(since))));
    let mut tip = format!(
        "{} · {} · {}",
        child_name(pane),
        clean(&provider_name(pane)),
        clean(&state)
    );
    if let Some(age) = age {
        tip.push(' ');
        tip.push_str(&age);
    }
    tip
}

/// What a row shows under its lines for its child agents: the waiting line while a shelved
/// one waits, then the crew line. None without any child agent.
fn children_block(
    kids: &TaskChildren,
    width: f32,
    wait_caps: Option<&[String]>,
    thumb: &mut Option<AnyElement>,
    measure: Measure,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Option<AnyElement> {
    let crew = crew(kids);
    if crew.agents() == 0 {
        return None;
    }
    let shown = if width >= theme::SIDEBAR_WIDTH {
        FACES_WIDE
    } else {
        FACES_NARROW
    };
    // The row's room inside the sidebar's and the row's insets.
    let room = width - 2. * (theme::SIDEBAR_INSET + theme::ROW_INSET);
    let drawn = crew.agents().min(shown);
    let slots = drawn + usize::from(crew.agents() > drawn);
    let agents_word = agents_word_fits(room, &crew, slots, measure);
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(LINE_GAP * 2.))
            .text_size(px(theme::TEXT_XS))
            .text_color(c.muted)
            .children(waiting_line(kids).map(|w| waiting_row(w, wait_caps, c, cx)))
            .child(
                crew_line(&crew, drawn, agents_word, c, cx).when_some(thumb.take(), |l, thumb| {
                    l.child(div().flex_1()).child(thumb)
                }),
            )
            .into_any_element(),
    )
}

/// A click that brings child `address` in front: off its task's shelf beside its parent, or
/// its pane focused when open; the row's own click is left alone.
fn opens_child(
    address: SharedString,
    cx: &mut Context<WorkspaceWindow>,
) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(move |w, _, window, cx| {
        cx.stop_propagation();
        w.show_child(&address, window, cx);
    })
}

/// The tooltip of child `address`, read when hovered: `tip` over its pane, as the window has it
/// then.
fn child_tooltip(
    address: SharedString,
    tip: fn(&Pane, u64) -> String,
    cx: &mut Context<WorkspaceWindow>,
) -> impl Fn(&mut gpui::Window, &mut gpui::App) -> gpui::AnyView + 'static {
    let window = cx.entity().downgrade();
    move |_, cx| {
        let text = window
            .upgrade()
            .and_then(|w| {
                w.read(cx)
                    .workspace()
                    .pane(&address)
                    .map(|p| tip(p, crate::workspace::now_ms()))
            })
            .unwrap_or_else(|| address.to_string());
        cx.new(|_| Tooltip::new(text, None)).into()
    }
}

/// `<face> <name> <what it asks> +N waiting … Open <caps>`, in the attention colour: the caps
/// of `next_waiting`, the key that reaches it.
fn waiting_row(
    w: WaitingLine,
    caps: Option<&[String]>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let address = SharedString::from(w.pane.address.clone());
    let mut tint = c.attention;
    tint.a = 0.14;
    line()
        .id("waiting")
        .h(px(22.))
        .px(px(6.))
        .rounded(px(6.))
        .bg(tint)
        .cursor_pointer()
        .on_click(opens_child(address, cx))
        .child(avatar::face_with_pip(
            face_of(sections::face_seed(w.pane)),
            WAIT_FACE,
            WAIT_FACE / 2.,
            provider(w.pane),
            c,
        ))
        .child(
            div()
                .flex_none()
                .text_color(c.text)
                .font_weight(FontWeight::SEMIBOLD)
                .child(w.name),
        )
        .child(text(w.title))
        .when(w.more > 0, |l| {
            l.child(
                div()
                    .flex_none()
                    .text_color(c.attention)
                    .child(format!("+{} waiting", w.more)),
            )
        })
        .child(
            div()
                .flex_none()
                .text_color(c.attention)
                .font_weight(FontWeight::SEMIBOLD)
                .child("Open"),
        )
        .children(caps.map(|caps| theme::kbd(caps, KbdSize::Small, c)))
}

/// How wide a stack of `n` crew faces is: one face, then each next one a face less the overlap
/// further. Each face sits at its own offset, so the stack never reaches into the label.
pub(super) fn stack_width(n: usize) -> f32 {
    let side = FACE + 2. * RING;
    match n {
        0 => 0.,
        n => side + (n - 1) as f32 * (side - FACE_OVERLAP),
    }
}

/// Where the `at`-th face of a stack starts.
fn stack_offset(at: usize) -> f32 {
    at as f32 * (FACE + 2. * RING - FACE_OVERLAP)
}

/// What a text is wide: `(text, size, semibold)` to its width in pixels.
type Measure<'m> = &'m dyn Fn(&str, f32, bool) -> f32;

/// Measures text as the sidebar sets it: each character's advance in the UI font (resolved as
/// GPUI resolves it to draw, its fallbacks included), plus a pixel of slack each side. A
/// character the font lacks counts six tenths of the size.
fn measurer(cx: &gpui::App) -> impl Fn(&str, f32, bool) -> f32 + use<> {
    let system = cx.text_system().clone();
    let regular = system.resolve_font(&gpui::font(UI_FONT));
    let semibold = system.resolve_font(&gpui::Font {
        weight: FontWeight::SEMIBOLD,
        ..gpui::font(UI_FONT)
    });
    move |text: &str, size: f32, bold: bool| {
        let font = if bold { semibold } else { regular };
        let width: f32 = text
            .chars()
            .map(|ch| {
                system
                    .advance(font, px(size), ch)
                    .map_or(0.6 * size, |a| f32::from(a.width))
            })
            .sum();
        width + 2.
    }
}

/// `· K waiting` after `N agents`, `K waiting` alone.
fn waiting_words(waiting: usize, after_agents: bool) -> String {
    if after_agents {
        format!("· {waiting} waiting")
    } else {
        format!("{waiting} waiting")
    }
}

/// Whether `N agents` fits in `room` beside the crew's faces (`slots` of them, `+N` counted)
/// and `K waiting`, which always stays. Words are dropped whole, never cut.
pub(super) fn agents_word_fits(room: f32, crew: &Crew, slots: usize, measure: Measure) -> bool {
    let agents = crew.agents();
    if agents == 0 {
        return false;
    }
    let words = measure(&count(agents, "agent", "agents"), theme::TEXT_XS, false);
    let label = if crew.waiting > 0 {
        words + WORD_GAP + measure(&waiting_words(crew.waiting, true), theme::TEXT_XS, true)
    } else {
        words
    };
    stack_width(slots) + CREW_GAP + label <= room
}

/// The crew: the agents' faces stacked, then `N agents · K waiting`.
fn crew_line(
    crew: &Crew,
    drawn: usize,
    agents_word: bool,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> gpui::Div {
    let agents = crew.agents();
    let more = agents - drawn;
    let faces: Vec<AnyElement> = crew
        .faces
        .iter()
        .take(drawn)
        .enumerate()
        .map(|(i, m)| crew_face(m, i, c, cx).into_any_element())
        .collect();
    let side = FACE + 2. * RING;
    line()
        .h(px(24.))
        .gap(px(CREW_GAP))
        .child(
            div()
                .relative()
                .flex_none()
                .w(px(stack_width(drawn + usize::from(more > 0))))
                .h(px(side))
                .children(faces)
                .when(more > 0, |f| {
                    f.child(
                        div()
                            .absolute()
                            .left(px(stack_offset(drawn)))
                            .size(px(side))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(c.raised)
                            .text_size(px(9.))
                            .child(format!("+{more}")),
                    )
                }),
        )
        .when(agents_word || crew.waiting > 0, |l| {
            l.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .gap(px(WORD_GAP))
                    .whitespace_nowrap()
                    .when(agents_word, |t| t.child(count(agents, "agent", "agents")))
                    .when(crew.waiting > 0, |t| {
                        t.child(
                            div()
                                .text_color(c.attention)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(waiting_words(crew.waiting, agents_word)),
                        )
                    }),
            )
        })
}

/// `1 agent`, `3 agents`.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One face of the crew, at its offset in the stack: ringed in the attention colour when
/// blocked, in the accent while working, no ring otherwise (the border stays, clear, so every
/// face has the same size and no seam shows on a hovered row); faded, and no click
/// ([`Member::opens`]), once its program ended; a dot at its corner while a pane shows it.
fn crew_face(
    m: &Member,
    at: usize,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let state = m.pane.status.as_ref().map(|s| s.state.as_str());
    let ring = match state {
        _ if m.finished => gpui::transparent_black(),
        Some("blocked") => c.attention,
        Some("working") => c.accent,
        _ => gpui::transparent_black(),
    };
    div()
        .id(("face", at))
        .absolute()
        .left(px(stack_offset(at)))
        .size(px(FACE + 2. * RING))
        .rounded_full()
        .border(px(RING))
        .border_color(ring)
        .when(m.finished, |f| f.opacity(FADED))
        .tooltip(child_tooltip(m.address.clone(), face_tip, cx))
        .when(m.opens(), |f| {
            f.cursor_pointer()
                .on_click(opens_child(m.address.clone(), cx))
        })
        .child(avatar::face(
            face_of(sections::face_seed(m.pane)),
            FACE,
            FACE / 2.,
            c,
        ))
        .when(m.open, |f| {
            f.child(
                div()
                    .absolute()
                    .right(px(-2.))
                    .bottom(px(-2.))
                    .size(px(OPEN_MARK))
                    .rounded_full()
                    .bg(c.accent),
            )
        })
}

/// The row's tile: the agent's face with its provider's pip, a shell's terminal on a `raised`
/// tile without one.
fn agent_tile(row: &TaskRow, c: &Chrome) -> AnyElement {
    if row.agent_icon != AgentIcon::Shell {
        return avatar::face_with_pip(
            face_of(&row.seed),
            TILE,
            theme::CHIP_RADIUS,
            row.agent_icon,
            c,
        )
        .into_any_element();
    }
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(TILE))
        .rounded(px(theme::CHIP_RADIUS))
        .bg(c.raised)
        .child(icon(
            row.agent_icon.path(),
            TILE_ICON,
            row.agent_icon.color(c),
        ))
        .into_any_element()
}

/// The browser's thumbnail, at the end of its line, its intent on hover; then its page's bug
/// count, when there is one.
fn browser_thumb(id: u64, mark: &BrowserMark<Arc<RenderImage>>, c: &Chrome) -> AnyElement {
    let hover = SharedString::from(mark.hover.clone());
    let thumb = div()
        .id(("browser-thumb", id))
        .debug_selector(move || format!("browser-thumb-{id}"))
        .flex_none()
        .w(px(THUMB_W))
        .h(px(THUMB_H))
        .overflow_hidden()
        .rounded(px(3.))
        .border_1()
        .border_color(c.hairline)
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(hover.clone(), None)).into())
        .child(
            img(ImageSource::Render(mark.thumbnail.clone()))
                .size_full()
                .object_fit(ObjectFit::Cover),
        );
    let Some(dot) = mark.dot() else {
        return thumb.into_any_element();
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(WORD_GAP))
        .child(thumb)
        .child(
            div()
                .debug_selector(move || format!("browser-bugs-{id}"))
                .flex_none()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.danger)
                .child(dot),
        )
        .into_any_element()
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
        BrowserMark, FACE, FACE_OVERLAP, RING, agents_word_fits, browser_mark, child_name, crew,
        drawn, empty_shown, folds, listed, sections, short_label, shown, stack_width, waiting_line,
    };
    use crate::keymap::KeymapView;
    use crate::sections::{
        AgentIcon, RowState, task_children, task_row, task_sections, task_title,
    };
    use crate::sidebar::{ATTENTION, SETTLED, SHELLS, WORKING, opens_by_default};
    use crate::window::browsers::{Gesture, GestureResult};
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

    /// `a` with child agents `b` working, `c` blocked and `d` finished, then commands `e`
    /// running, `f` succeeded, `g` failed and `h` stopped: none of them has a face.
    fn crew_of_four() -> Workspace {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        for (address, state) in [("b", "working"), ("c", "blocked"), ("d", "working")] {
            ws.apply(&child_agent(address, "a", state));
        }
        for address in ["e", "f", "g", "h"] {
            ws.apply(&CoreEvent::Created(TerminalInfo {
                address: address.into(),
                state: "live".into(),
                parent: Some("a".into()),
                die_with_parent: true,
                argv: vec!["cargo".into()],
                ..TerminalInfo::default()
            }));
        }
        for (address, exit_code) in [("d", Some(0)), ("f", Some(0)), ("g", Some(1)), ("h", None)] {
            ws.apply(&CoreEvent::Finished {
                terminal: address.into(),
                exit_code,
            });
        }
        ws
    }

    /// A stand-in for the font: half the size a character, six tenths in semibold.
    fn measure(text: &str, size: f32, bold: bool) -> f32 {
        let per = if bold { 0.6 } else { 0.5 };
        text.chars().count() as f32 * per * size
    }

    #[test]
    fn the_agents_word_goes_only_when_short() {
        let ws = crew_of_four();
        let kids = task_children(&ws.children_of(ws.tabs[0].id));
        let team = crew(&kids);
        // Three faces 57, a gap of 8, `3 agents · 1 waiting` 120.6: 185.6.
        let fits = |room: f32| agents_word_fits(room, &team, 3, &measure);
        assert!(fits(185.6));
        assert!(!fits(185.), "`3 agents` goes, `1 waiting` stays");
        let empty = task_children(&[]);
        assert!(
            !agents_word_fits(400., &crew(&empty), 0, &measure),
            "never `0 agents`"
        );
    }

    #[test]
    fn only_a_live_face_opens_its_child() {
        let ws = crew_of_four();
        let kids = task_children(&ws.children_of(ws.tabs[0].id));
        let team = crew(&kids);
        let opens: Vec<(&str, bool)> = team
            .faces
            .iter()
            .map(|m| (m.address.as_ref(), m.opens()))
            .collect();
        assert_eq!(
            opens,
            [("c", true), ("b", true), ("d", false)],
            "a finished agent has nothing left to show, as a finished command"
        );
    }

    #[test]
    fn the_crew_counts_agents_and_who_waits() {
        let ws = crew_of_four();
        let kids = task_children(&ws.children_of(ws.tabs[0].id));
        let team = crew(&kids);
        let faces: Vec<(&str, bool)> = team
            .faces
            .iter()
            .map(|m| (m.pane.address.as_str(), m.finished))
            .collect();
        assert_eq!(
            faces,
            [("c", false), ("b", false), ("d", true)],
            "most urgent first, the finished last"
        );
        assert_eq!(team.agents(), 3);
        assert_eq!(team.waiting, 1);
        let empty = task_children(&[]);
        let none = crew(&empty);
        assert_eq!((none.agents(), none.waiting), (0, 0));
    }

    #[test]
    fn a_blocked_child_does_not_rename_its_task() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            status: Some(Status {
                state: "working".into(),
                app: "claude-code".into(),
                title: "parent work".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }]));
        let CoreEvent::Created(mut info) = child_agent("b", "a", "blocked") else {
            unreachable!()
        };
        if let Some(status) = info.status.as_mut() {
            status.title = "child asks".into();
        }
        ws.apply(&CoreEvent::Created(info));
        let keys = KeymapView::from_config(&sh1ft_config::Config::default());
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        assert_eq!(row.title, "parent work");
        assert_eq!(task_title(&ws, &ws.tabs[0]), "parent work");
        assert_eq!(row.state, "1 child waiting");
        assert_eq!(row.state_kind, RowState::Waiting);
        assert_eq!(row.agent_icon, AgentIcon::Claude, "the task's own agent");
        ws.apply(&child_agent("c", "a", "blocked"));
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        assert_eq!(row.state, "2 children waiting");
        assert_eq!(row.title, "parent work");
    }

    #[test]
    fn an_opened_blocked_child_leaves_its_task_row_alone() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            name: Some("lead".into()),
            status: Some(Status {
                state: "idle".into(),
                app: "claude-code".into(),
                title: "parent work".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }]));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            address: "b".into(),
            state: "live".into(),
            parent: Some("a".into()),
            name: Some("bash".into()),
            status: Some(Status {
                state: "blocked".into(),
                app: "codex".into(),
                title: "child asks".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }));
        let keys = KeymapView::from_config(&sh1ft_config::Config::default());
        let before = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        ws.focus("b");
        assert_eq!(ws.tabs[0].visible(), ["a", "b"], "opened beside its parent");
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        assert_eq!(row.title, "parent work");
        assert_eq!(task_title(&ws, &ws.tabs[0]), "parent work");
        assert_eq!(row.seed, "lead");
        assert_eq!(row.agent_icon, AgentIcon::Claude);
        assert_eq!(row.agent, before.agent);
        assert_eq!(row.state, "1 child waiting", "it still needs you");
        assert_eq!(row.state_kind, RowState::Waiting);
    }

    #[test]
    fn an_opened_child_that_does_not_wait_leaves_the_row_to_its_task() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            TerminalInfo {
                address: "a".into(),
                state: "live".into(),
                status: Some(Status {
                    state: "done".into(),
                    app: "claude-code".into(),
                    title: "parent work".into(),
                    ..Status::default()
                }),
                ..TerminalInfo::default()
            },
            TerminalInfo {
                address: "s".into(),
                state: "live".into(),
                ..TerminalInfo::default()
            },
        ]));
        let keys = KeymapView::from_config(&sh1ft_config::Config::default());
        let shell_task = ws.tabs[1].id;
        let before = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        for (child, parent, state) in [("b", "a", "working"), ("c", "s", "working")] {
            ws.apply(&CoreEvent::Created(TerminalInfo {
                address: child.into(),
                state: "live".into(),
                parent: Some(parent.into()),
                status: Some(Status {
                    state: state.into(),
                    app: "codex".into(),
                    title: "child work".into(),
                    ..Status::default()
                }),
                ..TerminalInfo::default()
            }));
            ws.focus(child);
            assert!(
                ws.tabs.iter().any(|t| t.visible().contains(&child)),
                "{child} opened"
            );
        }
        let row = task_row(&ws, &ws.tabs[0], 0, None, &keys);
        assert_eq!(row.title, "parent work");
        assert!(!row.state.contains("waiting"), "{}", row.state);
        assert_eq!(
            (row.state, row.state_kind),
            (before.state, before.state_kind),
            "the parent's own line"
        );
        let tab = ws.tabs.iter().find(|t| t.id == shell_task).cloned();
        let row = tab.map(|t| task_row(&ws, &t, 0, None, &keys));
        let row = row.expect("the shell task");
        assert_eq!(
            (row.state.as_str(), row.state_kind),
            ("", RowState::Quiet),
            "a shell task keeps its quiet line"
        );
    }

    #[test]
    fn a_crew_stack_is_as_wide_as_its_faces() {
        let side = FACE + 2. * RING;
        let step = side - FACE_OVERLAP;
        assert_eq!(stack_width(0), 0.);
        assert_eq!(stack_width(1), side);
        for n in [2, 5, 6, 9] {
            assert_eq!(stack_width(n), side + (n - 1) as f32 * step, "{n} faces");
            assert!(stack_width(n) > stack_width(n - 1), "each face adds room");
        }
    }

    #[test]
    fn the_waiting_line_strips_what_the_terminal_sent() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![TerminalInfo {
            address: "a".into(),
            state: "live".into(),
            ..TerminalInfo::default()
        }]));
        let CoreEvent::Created(mut info) = child_agent("b", "a", "blocked") else {
            unreachable!()
        };
        info.name = Some("review\u{1b}[31mer\u{7}".into());
        if let Some(status) = info.status.as_mut() {
            status.title = "fix\u{1b}[31m the\u{7}\u{9b} build".into();
        }
        ws.apply(&CoreEvent::Created(info));
        ws.apply(&child_agent("c", "a", "blocked"));
        ws.apply(&child_agent("d", "a", "working"));
        let kids = task_children(&ws.children_of(ws.tabs[0].id));
        let line = waiting_line(&kids).unwrap();
        assert_eq!(line.pane.address, "b");
        assert_eq!(line.name, "review[31mer");
        assert_eq!(line.title, "fix[31m the buil…", "cut short as every label");
        assert_eq!(line.more, 1);
        // Without a name, its provider; nothing waits, no line.
        assert_eq!(child_name(ws.pane("c").unwrap()), "Claude Code");
        assert_eq!(short_label(&"x".repeat(40)).chars().count(), 17);
        let calm = task_children(&[ws.pane("d").unwrap()]);
        assert_eq!(waiting_line(&calm), None);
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

    fn gesture(agent: Option<&str>, words: &str, intent: Option<&str>) -> Gesture {
        Gesture {
            agent: agent.map(str::to_owned),
            words: words.into(),
            intent: intent.map(str::to_owned),
            at: std::time::Instant::now(),
            result: GestureResult::Done,
            bugs: 0,
        }
    }

    #[test]
    fn a_driven_browser_adds_a_thumbnail_to_the_row() {
        let history = [
            gesture(
                Some("t1"),
                "goto /login",
                Some("Ouvre la page\nde connexion"),
            ),
            gesture(None, "reload", None),
        ];
        assert_eq!(
            browser_mark(true, Some("thumb"), history.iter(), 0),
            Some(BrowserMark {
                thumbnail: "thumb",
                hover: "Ouvre la page de connexion".into(),
                bugs: 0,
            }),
            "the latest agent gesture's intent, on one line"
        );
        let plain = [gesture(Some("t1"), "goto /\u{202e}login", None)];
        assert_eq!(
            browser_mark(true, Some(1), plain.iter(), 0).map(|m| m.hover),
            Some("goto /login".into()),
            "without an intent, its words"
        );
    }

    #[test]
    fn an_idle_browser_adds_nothing() {
        let driven = [gesture(Some("t1"), "goto /", None)];
        assert_eq!(
            browser_mark(false, Some(1), driven.iter(), 0),
            None,
            "stopped"
        );
        let owner = [gesture(None, "goto /", None)];
        assert_eq!(
            browser_mark(true, Some(1), owner.iter(), 0),
            None,
            "no agent drove it"
        );
        assert_eq!(
            browser_mark::<u8>(true, None, driven.iter(), 0),
            None,
            "not captured yet"
        );
    }

    #[test]
    fn the_sidebar_shows_page_bugs_after_the_thumbnail() {
        let driven = [gesture(Some("t1"), "goto /", None)];
        let mark = browser_mark(true, Some(1), driven.iter(), 2).unwrap();
        assert_eq!(mark.bugs, 2);
        assert_eq!(mark.dot().as_deref(), Some("● 2"));
    }

    #[test]
    fn no_bugs_no_dot() {
        let driven = [gesture(Some("t1"), "goto /", None)];
        let mark = browser_mark(true, Some(1), driven.iter(), 0).unwrap();
        assert_eq!(mark.dot(), None);
        assert_eq!(
            browser_mark(false, Some(1), driven.iter(), 3),
            None,
            "a stopped browser shows neither thumbnail nor count"
        );
    }
}
