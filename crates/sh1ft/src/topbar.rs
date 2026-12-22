//! The bar above the panes: the selected task's title chip at the left, its shelf's chips, Keep
//! Awake and `+ Add` at the right. Drawn every frame from the workspace alone: no disk, no git.

use std::path::PathBuf;

use gpui::{
    BoxShadow, Context, Div, FontWeight, MouseButton, SharedString, Stateful, canvas, div, point,
    prelude::*, px,
};

use crate::awake::Mode;
use crate::browser::browser_target;
use crate::diff::review::sanitize;
use crate::layout::Rect;
use crate::panebar::bar_text;
use crate::sections::{
    Section, TaskRow, child_label, child_waits, pane_section, task_row, task_sections,
};
use crate::sidebar::icon;
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{Workspace, now_ms};

/// The height of the task pill, the shelf chips and `+ Add`.
const PILL: f32 = 30.;
/// Their corner radius.
const PILL_RADIUS: f32 = 8.;
/// The inset of the task pill's content, and of a shelf chip's.
const TASK_PAD: f32 = 12.;
const CHIP_PAD: f32 = 10.;
/// Keep Awake's cup.
const AWAKE_ICON: f32 = 14.;
/// The square of the sidebar's hide and show buttons, and their icon.
pub(crate) const SIDEBAR_BUTTON: f32 = 28.;
const SIDEBAR_ICON: f32 = 16.;
/// Collapsed, the show button starts this far right of the last traffic light.
const SHOW_GAP: f32 = 10.;
/// The Needs you dot on the show button, and the ring of the button's fill around it.
const DOT: f32 = 6.;
const DOT_RING: f32 = 1.;

/// A shelf chip's words: its pane's bar title (a child's name, else its agent or program), and
/// whether that pane waits for the owner (it would put its task in Needs you).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chip {
    pub title: String,
    /// The bar's muted line, when another chip has the same title.
    pub place: Option<String>,
    pub waits: bool,
    /// A child command that failed: it stays until the owner closes it.
    pub failed: bool,
}

/// The selected task's chips, in [`Workspace::shelf_chips`] order: the shelved panes, then the
/// panes a fill hides. Chips with the same title also carry their bar's muted line.
pub(crate) fn chips(ws: &Workspace, now_ms: u64) -> Vec<Chip> {
    let texts: Vec<_> = ws
        .shelf_chips()
        .iter()
        .map(|leaf| {
            let mut text = bar_text(ws, leaf, now_ms);
            let child = ws.pane(leaf).filter(|p| ws.is_child(&p.address));
            if let Some(pane) = child {
                text.title = sanitize(&child_label(pane));
            }
            (leaf.clone(), text, child)
        })
        .collect();
    texts
        .iter()
        .map(|(leaf, text, child)| {
            let twin = texts
                .iter()
                .filter(|(_, t, _)| t.title == text.title)
                .count()
                > 1;
            // A child needs you only when blocked, as on its task's row.
            let waits = match child {
                Some(pane) => pane.agent && !pane.finished && child_waits(pane),
                None => ws
                    .pane(leaf)
                    .is_some_and(|p| pane_section(p) == Some(Section::Attention)),
            };
            Chip {
                title: text.title.clone(),
                place: Some(text.sub.clone()).filter(|sub| twin && !sub.is_empty()),
                waits,
                failed: child.is_some_and(|p| p.failed_command()),
            }
        })
        .collect()
}

/// The title chip's words: the task's title, then `<agent> on <place>` muted (the place alone
/// without an agent).
pub(crate) fn title_words(row: &TaskRow) -> (String, String) {
    let muted = match &row.agent {
        Some(agent) if !row.place.is_empty() => format!("{agent} on {}", row.place),
        Some(agent) => agent.clone(),
        None => row.place.clone(),
    };
    (row.title.clone(), muted)
}

/// The top bar, on the window's backdrop.
pub(crate) fn top_bar(w: &WorkspaceWindow, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let ws = w.workspace();
    let now = now_ms();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    // The project's color keys on what the sidebar's dot keys on.
    let title = ws.selected_tab().map(|tab| {
        let row = task_row(ws, tab, now, home.as_deref(), w.keymap());
        let (title, muted) = title_words(&row);
        (title, muted, row.project_key)
    });
    // Collapsed, the bar starts right of the traffic lights with the show button; the main
    // area's own padding already holds it `MAIN_PAD` in.
    let collapsed = w.sidebar_width() == 0.;
    let waits = !task_sections(ws).attention.is_empty();
    let show =
        collapsed.then(|| show_button(waits, w.keymap().action_caps("toggle_sidebar"), c, cx));
    let leaves = ws.shelf_chips();
    let (motion, instant) = w.pane_motion();
    // Measured afresh on every paint: a chip that left the shelf leaves no bounds behind.
    motion.chip_bounds.borrow_mut().clear();
    let chips = chips(ws, now)
        .into_iter()
        .zip(leaves)
        .enumerate()
        .map(|(i, (chip, leaf))| {
            // A chip shows as its card lands on it.
            let opacity = motion.landing(&leaf, instant).unwrap_or(1.);
            let bounds = motion.chip_bounds.clone();
            let hovered = leaf.clone();
            // `cmd-w` over a browser's chip ends that browser, after a question: its tooltip
            // says so.
            let close_caps = browser_target(&leaf).map(|_| w.keymap().action_caps("close_pane"));
            shelf_chip(i, chip, c, cx)
                .opacity(opacity)
                .when_some(close_caps, |chip, caps| {
                    chip.tooltip(move |_, cx| {
                        cx.new(|_| Tooltip::new("Closes the browser", caps.clone()))
                            .into()
                    })
                })
                .on_hover(cx.listener(move |w, over: &bool, _, _| w.hover_chip(&hovered, *over)))
                .child(
                    canvas(
                        move |b, _, _| {
                            let r = Rect {
                                x: b.origin.x.into(),
                                y: b.origin.y.into(),
                                w: b.size.width.into(),
                                h: b.size.height.into(),
                            };
                            bounds.borrow_mut().insert(leaf, r);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
        });
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(theme::TOP_BAR))
        .gap(px(6.))
        .when(collapsed, |bar| {
            bar.pl(px(theme::TRAFFIC_LIGHTS_RIGHT + SHOW_GAP - theme::MAIN_PAD))
        })
        .text_size(px(theme::TEXT_BODY))
        .children(show)
        .child(
            div().flex_1().min_w_0().flex().children(
                title.map(|(title, muted, project)| title_chip(title, muted, &project, c)),
            ),
        )
        // Too many chips clip rather than push `+ Add` out of the window.
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .children(chips),
        )
        .child(keep_awake(w.awake(), c, cx))
        .child(add_button(w.keymap().action_caps("add_pane"), c, cx))
}

/// What the pill, the chips and `+ Add` share: their height and corners, content in a row.
fn pill() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .h(px(PILL))
        .rounded(px(PILL_RADIUS))
        .whitespace_nowrap()
}

/// The selected task: its project's dot, its title, then whose agent works where.
fn title_chip(title: String, muted: String, project: &str, c: &Chrome) -> Div {
    pill()
        .px(px(TASK_PAD))
        .bg(c.raised)
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .size(px(theme::PROJECT_DOT))
                .rounded_full()
                .bg(c.tint(project)),
        )
        .child(div().flex_none().text_color(c.text).child(title))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(muted),
        )
}

fn shelf_chip(
    i: usize,
    chip_words: Chip,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Stateful<Div> {
    let hover = c.hover;
    pill()
        .id(("shelf", i))
        .debug_selector(move || format!("shelf-chip-{i}"))
        .flex_none()
        .px(px(CHIP_PAD))
        .bg(c.chip)
        .shadow(vec![BoxShadow {
            color: c.shadow,
            offset: point(px(0.), px(1.)),
            blur_radius: px(1.),
            spread_radius: px(0.),
        }])
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .when(chip_words.waits, |d| {
            d.child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(c.status(Some("blocked"))),
            )
        })
        // A failed command: its dot and its name in the error colour.
        .when(chip_words.failed, |d| {
            d.child(div().flex_none().size(px(6.)).rounded_full().bg(c.danger))
        })
        .child(
            div()
                .text_color(if chip_words.failed { c.danger } else { c.text })
                .child(chip_words.title),
        )
        .children(chip_words.place.map(|place| {
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(place)
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |w, _, window, cx| w.restore_chip(i, window, cx)))
}

/// A cup: muted when Off, plain in Auto with a dot while it holds, accent when On.
fn keep_awake(
    (mode, holding): (Mode, bool),
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Stateful<Div> {
    let color = match mode {
        Mode::Off => c.muted,
        Mode::Auto => c.text,
        Mode::On => c.accent,
    };
    let label = mode.label();
    div()
        .id("keep-awake")
        .debug_selector(|| "keep-awake".into())
        .relative()
        .flex_none()
        .size(px(PILL))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(PILL_RADIUS))
        .hover(|s| s.bg(c.hover))
        .cursor_pointer()
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(label, None)).into())
        .on_click(cx.listener(|w, _, window, cx| w.cycle_awake(window, cx)))
        .child(icon("icons/coffee.svg", AWAKE_ICON, color))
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

/// "Show sidebar", first in the bar while the sidebar is collapsed. A dot in the attention
/// color, ringed by the button's fill, says that a task needs you.
fn show_button(
    waits: bool,
    caps: Option<Vec<String>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Stateful<Div> {
    let ring = theme::backdrop(c);
    sidebar_button("sidebar-show", "Show sidebar", caps, c)
        .debug_selector(|| "sidebar-show".into())
        .on_click(cx.listener(|w, _, _, cx| w.toggle_sidebar(cx)))
        .when(waits, |b| {
            b.child(
                div()
                    .debug_selector(|| "sidebar-show-dot".into())
                    .absolute()
                    .top(px(4.))
                    .right(px(4.))
                    .size(px(DOT + 2. * DOT_RING))
                    .rounded_full()
                    .border(px(DOT_RING))
                    .border_color(ring)
                    .bg(c.attention),
            )
        })
}

/// The sidebar's hide or show button: the sidebar icon, muted, with a hover fill and a tooltip
/// that shows the shortcut.
pub(crate) fn sidebar_button(
    id: &'static str,
    label: &'static str,
    caps: Option<Vec<String>>,
    c: &Chrome,
) -> Stateful<Div> {
    div()
        .id(id)
        .relative()
        .flex_none()
        .size(px(SIDEBAR_BUTTON))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(PILL_RADIUS))
        .hover(|s| s.bg(c.hover))
        .cursor_pointer()
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(label, caps.clone())).into())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon("icons/sidebar-simple.svg", SIDEBAR_ICON, c.muted))
}

/// The text a hovered control shows, with the caps of its shortcut when it has one.
pub(crate) struct Tooltip {
    label: SharedString,
    caps: Option<Vec<String>>,
}

impl Tooltip {
    pub(crate) fn new(label: impl Into<SharedString>, caps: Option<Vec<String>>) -> Tooltip {
        Tooltip {
            label: label.into(),
            caps,
        }
    }
}

impl gpui::Render for Tooltip {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::current(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(theme::RADIUS))
            .bg(c.window)
            .border_1()
            .border_color(c.hairline)
            .text_size(px(theme::TEXT_XS))
            .text_color(c.text)
            .child(self.label.clone())
            .children(
                self.caps
                    .as_ref()
                    .map(|caps| theme::kbd(caps, KbdSize::Small, &c)),
            )
    }
}

/// `+ Add`, with the caps of the key that opens it.
fn add_button(
    caps: Option<Vec<String>>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Stateful<Div> {
    pill()
        .id("add-pane")
        .debug_selector(|| "add-pane".into())
        .flex_none()
        .px(px(CHIP_PAD))
        .bg(c.accent)
        .cursor_pointer()
        .hover(|d| d.opacity(0.9))
        .text_color(theme::on_accent(c))
        .font_weight(FontWeight::SEMIBOLD)
        .child("+ Add")
        .children(caps.map(|caps| theme::kbd_on_accent(&caps, c)))
        .on_click(cx.listener(|w, _, _, cx| w.open_add_palette(cx)))
}

#[cfg(test)]
mod tests {
    use sh1ft_hc::{CoreEvent, Status, TerminalInfo};

    use super::*;
    use crate::sections::{AgentIcon, RowState};

    fn terminal(address: &str, state: Option<&str>) -> TerminalInfo {
        TerminalInfo {
            address: address.into(),
            state: "live".into(),
            status: state.map(|state| Status {
                state: state.into(),
                app: "claude-code".into(),
                ..Status::default()
            }),
            ..TerminalInfo::default()
        }
    }

    #[test]
    fn the_shelf_shows_its_panes_and_who_waits() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None),
            terminal("b", Some("blocked")),
            terminal("c", None),
        ]));
        let here = ws.tabs[0].id;
        assert!(chips(&ws, 0).is_empty(), "an empty shelf: no chip");
        ws.move_leaf("b", here);
        ws.move_leaf("c", here);
        ws.focus("b");
        ws.minimize_focused();
        let shelf = chips(&ws, 0);
        assert_eq!(
            shelf,
            [Chip {
                title: "Claude Code".into(),
                place: None,
                waits: true,
                failed: false,
            }]
        );
        // Filled: the other visible panes show as chips too, after the shelf.
        ws.focus("a");
        ws.toggle_zoom();
        let all = chips(&ws, 0);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], shelf[0]);
        assert!(!all[1].waits);
    }

    #[test]
    fn a_shelved_agent_done_off_screen_waits_too() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("a", None),
            terminal("b", Some("working")),
            terminal("c", Some("working")),
        ]));
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.move_leaf("c", here);
        ws.focus("b");
        ws.minimize_focused();
        ws.focus("c");
        ws.minimize_focused();
        ws.focus("a");
        for (terminal, state) in [("b", "done"), ("c", "error")] {
            ws.apply(&CoreEvent::Status {
                terminal: terminal.into(),
                status: Some(Status {
                    state: state.into(),
                    app: "claude-code".into(),
                    ..Status::default()
                }),
            });
        }
        let waits: Vec<bool> = chips(&ws, 0).iter().map(|c| c.waits).collect();
        assert_eq!(waits, [true, true], "unseen done and error need you");
        for leaf in ["b", "c"] {
            ws.panes
                .iter_mut()
                .find(|p| p.address == leaf)
                .unwrap()
                .unseen = false;
        }
        let waits: Vec<bool> = chips(&ws, 0).iter().map(|c| c.waits).collect();
        assert_eq!(waits, [false, false], "seen, they have settled");
    }

    #[test]
    fn a_child_chip_says_its_name_waits_when_blocked_and_marks_a_failure() {
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![terminal("a", None)]));
        let child = |address: &str, state: Option<&str>| TerminalInfo {
            parent: Some("a".into()),
            die_with_parent: true,
            ..terminal(address, state)
        };
        ws.apply(&CoreEvent::Created(TerminalInfo {
            name: Some("reviewer".into()),
            ..child("b", Some("idle"))
        }));
        ws.apply(&CoreEvent::Created(child("c", Some("blocked"))));
        ws.apply(&CoreEvent::Created(TerminalInfo {
            argv: vec!["cargo".into(), "test".into()],
            ..child("d", None)
        }));
        ws.apply(&CoreEvent::Finished {
            terminal: "d".into(),
            exit_code: Some(101),
        });
        let words: Vec<(String, bool, bool)> = chips(&ws, 0)
            .into_iter()
            .map(|c| (c.title, c.waits, c.failed))
            .collect();
        assert_eq!(
            words,
            [
                ("reviewer".into(), false, false),
                ("Claude Code".into(), true, false),
                ("cargo".into(), false, true),
            ],
            "a fresh idle child does not need you; a failed command says so"
        );
    }

    #[test]
    fn twin_chips_say_where_they_are() {
        let mut ws = Workspace::default();
        let shell = |address: &str, cwd: &str| TerminalInfo {
            cwd: Some(cwd.into()),
            ..terminal(address, None)
        };
        ws.apply(&CoreEvent::Snapshot(vec![
            shell("a", "/tmp/one"),
            shell("b", "/tmp/two"),
            shell("c", "/tmp/three"),
        ]));
        for pane in &mut ws.panes {
            pane.program = Some("zsh".into());
        }
        ws.panes[2].program = Some("htop".into());
        let here = ws.tabs[0].id;
        ws.move_leaf("b", here);
        ws.move_leaf("c", here);
        ws.focus("c");
        ws.toggle_zoom();
        let shelf = chips(&ws, 0);
        assert_eq!(shelf.len(), 2);
        assert_eq!(
            (shelf[0].title.as_str(), shelf[1].title.as_str()),
            ("zsh", "zsh")
        );
        assert_eq!(shelf[0].place.as_deref(), Some("one"));
        assert_eq!(shelf[1].place.as_deref(), Some("two"));
        // A title of its own needs no place.
        ws.focus("a");
        ws.toggle_zoom();
        assert!(chips(&ws, 0).iter().all(|chip| chip.place.is_none()));
    }

    #[test]
    fn the_title_chip_says_whose_agent_works_where() {
        let mut row = TaskRow {
            repo: "sh1ft".into(),
            state: String::new(),
            state_kind: RowState::Quiet,
            key: None,
            title: "Fix the shelf".into(),
            place: "feat/task-view".into(),
            fact: None,
            agent: Some("Claude Code".into()),
            agent_icon: AgentIcon::Claude,
            seed: "t1".into(),
            project_key: "/w/sh1ft/.git".into(),
        };
        assert_eq!(
            title_words(&row),
            (
                "Fix the shelf".into(),
                "Claude Code on feat/task-view".into()
            )
        );
        row.agent = None;
        assert_eq!(title_words(&row).1, "feat/task-view");
    }
}
