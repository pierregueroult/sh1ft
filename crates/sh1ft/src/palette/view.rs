//! How the palette draws: the launcher (its input row, grouped rows and footer), the comment and
//! token inputs, the config problems, and the scrim and panel that hold them over the window.

use std::path::Path;

use gpui::{
    AnimationExt, BoxShadow, Context, Div, FontWeight, Hsla, IntoElement, Rgba, div, point,
    prelude::*, px,
};
use sh1ft_config::Problem;

use super::{
    CommentInput, Entry, Group, Mode, Palette, Shown, TaskAction, TokenInput, token_prompt,
    token_shown,
};
use crate::appearance::AppearanceMode;
use crate::diff::diff_target;
use crate::keymap::KeymapView;
use crate::sections::{AgentIcon, agent_icon, own_agent, task_row, task_title};
use crate::theme::{self, Chrome, KbdSize};
use crate::window::WorkspaceWindow;
use crate::workspace::{Pane, Workspace, now_ms};

/// Rows shown at once; the list scrolls with the selection. A typed query shows at most eight
/// (seven results and the start row), so it never scrolls.
const ROWS: usize = 8;
/// The panel's width.
const WIDTH: f32 = 680.;
/// From the window's top to the panel.
const TOP: f32 = 120.;
/// The input row's height.
const INPUT_ROW: f32 = 52.;
/// A row's height.
const ROW: f32 = 40.;
/// The footer's height.
const FOOTER: f32 = 36.;
/// An icon tile's side, and its icon's.
const TILE: f32 = 24.;
const TILE_ICON: f32 = 14.;
/// The magnifying glass in the input row.
const SEARCH_ICON: f32 = 16.;
/// The query's text size.
const QUERY_TEXT: f32 = 15.;
/// The scope chip's and the agent chips' height.
const CHIP: f32 = 24.;

/// What the launcher reads besides itself: the workspace for its tasks' looks, the keymap for
/// their caps, home to name a folder.
pub(crate) struct Around<'a> {
    pub workspace: &'a Workspace,
    pub keymap: &'a KeymapView,
    pub home: &'a Path,
}

/// The scrim over the window: `#0A090E` at 55% on a dark theme, the text color at 22% on a
/// light one. Dark or light as [`theme::chrome`] tells them apart: the card darker than the text.
fn scrim(c: &Chrome) -> Hsla {
    if c.card.l <= c.text.l {
        Rgba {
            r: f32::from(0x0A_u8) / 255.,
            g: f32::from(0x09_u8) / 255.,
            b: f32::from(0x0E_u8) / 255.,
            a: 0.55,
        }
        .into()
    } else {
        Hsla { a: 0.22, ..c.text }
    }
}

/// A Phosphor icon (or an agent's logo) from the app's assets, in `color`.
fn icon(path: &'static str, size: f32, color: Hsla) -> impl IntoElement {
    gpui::svg()
        .path(path)
        .flex_none()
        .size(px(size))
        .text_color(color)
}

/// The group's header, in sentence case.
fn group_name(group: Group) -> &'static str {
    match group {
        Group::Tasks => "Tasks",
        Group::Panes => "Panes",
        Group::Branches => "Branches",
        Group::MergeRequests => "Merge requests",
        Group::Commands => "Commands",
        Group::Actions => "Actions",
        Group::StartNew => "Start something new",
        Group::NewPane => "New pane",
        Group::OtherTasks => "From another task",
    }
}

/// One line of the list: a group's header, or the row at this place in [`Palette::shown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Header(Group),
    Row(usize),
}

/// The lines drawn for groups of these sizes: the `rows` rows from the one that keeps `selected`
/// in view, each group's header above its first row in view. A row's index is its place in the
/// flattened list, headers left out, so the highlighted row is the one `enter` runs.
fn lines(groups: &[(Group, usize)], selected: usize, rows: usize, headers: bool) -> Vec<Line> {
    let start = selected.saturating_sub(rows.saturating_sub(1));
    let end = start + rows;
    let mut out = Vec::new();
    let mut index = 0;
    for &(group, len) in groups {
        let first = index.max(start);
        let last = (index + len).min(end);
        if first < last {
            if headers {
                out.push(Line::Header(group));
            }
            out.extend((first..last).map(Line::Row));
        }
        index += len;
    }
    out
}

/// A footer hint: its caps and what they do.
type Hint = (&'static [&'static str], &'static str);

/// The footer's hints for the palette's state.
fn hints(p: &Palette) -> &'static [Hint] {
    if p.mode == Mode::Add {
        &[(&["↑↓"], "Move"), (&["↩"], "Add")]
    } else if p.scope().is_some() {
        &[(&["↩"], "Run"), (&["⌫"], "Back to everything")]
    } else if p.query.trim().is_empty() {
        &[
            (&["↑↓"], "Move"),
            (&["↩"], "Open"),
            (&["Tab"], "Actions on a task"),
        ]
    } else {
        &[
            (&["↑↓"], "Move"),
            (&["↩"], "Open"),
            (&["Tab"], "Actions, or switch agent"),
        ]
    }
}

fn caps(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|&p| p.to_owned()).collect()
}

/// What a row shows.
struct Look {
    icon: &'static str,
    icon_color: Hsla,
    /// The tile's fill: `chip`, `accent` for the start row.
    tile: Hsla,
    dot: Option<Hsla>,
    title: String,
    /// Semibold rather than medium: the start row.
    strong: bool,
    /// The title in the accent: the appearance mode in force.
    accent: bool,
    subtitle: Option<String>,
    caps: Option<Vec<String>>,
    /// A check on the right: the choice in force.
    check: bool,
}

impl Look {
    fn new(icon: &'static str, title: String, c: &Chrome) -> Look {
        Look {
            icon,
            icon_color: c.muted,
            tile: c.chip,
            dot: None,
            title,
            strong: false,
            accent: false,
            subtitle: None,
            caps: None,
            check: false,
        }
    }
}

/// Each appearance mode's icon: the sun, the moon, or half of each for the system's.
fn appearance_icon(mode: AppearanceMode) -> &'static str {
    match mode {
        AppearanceMode::System => "icons/circle-half.svg",
        AppearanceMode::Light => "icons/sun.svg",
        AppearanceMode::Dark => "icons/moon.svg",
    }
}

const TERMINAL: &str = "icons/terminal-window.svg";
const DIFF: &str = "icons/git-diff.svg";

/// What a pane's project color keys on, as the sidebar's rows do: its repository, else its
/// folder. A diff pane keys on its terminal.
fn pane_key(ws: &Workspace, leaf: &str) -> Option<String> {
    let pane: &Pane = ws
        .pane(leaf)
        .or_else(|| diff_target(leaf).and_then(|t| ws.pane(t)))?;
    pane.project
        .as_ref()
        .map(|p| p.repo.as_path())
        .or(pane.cwd.as_deref())
        .map(|key| key.display().to_string())
}

/// The repository a branch's git root belongs to, as an open task's pane knows it; else the root.
fn root_key(ws: &Workspace, root: &Path) -> String {
    ws.panes
        .iter()
        .filter_map(|p| p.project.as_ref())
        .find(|p| p.checkout == root)
        .map_or(root, |p| p.repo.as_path())
        .display()
        .to_string()
}

fn look(p: &Palette, entry: &Entry, around: &Around, c: &Chrome) -> Look {
    let ws = around.workspace;
    match entry {
        Entry::Tab { id, title, .. } => {
            let Some(tab) = ws.tabs.iter().find(|t| t.id == *id) else {
                return Look::new(TERMINAL, title.clone(), c);
            };
            let row = task_row(ws, tab, now_ms(), Some(around.home), around.keymap);
            let subtitle = if row.state.is_empty() {
                row.repo
            } else {
                format!("{}, {}", row.repo, row.state)
            };
            Look {
                icon_color: row.agent_icon.color(c),
                dot: (!row.project_key.is_empty()).then(|| c.tint(&row.project_key)),
                subtitle: Some(subtitle),
                caps: row.key,
                ..Look::new(row.agent_icon.path(), row.title, c)
            }
        }
        Entry::Pane { leaf, title, task } => Look {
            dot: pane_key(ws, leaf).map(|key| c.tint(&key)),
            subtitle: Some(task.clone()),
            ..Look::new(
                if diff_target(leaf).is_some() {
                    DIFF
                } else {
                    TERMINAL
                },
                title.clone(),
                c,
            )
        },
        Entry::Branch {
            root,
            name,
            project,
            ..
        } => Look {
            dot: Some(c.tint(&root_key(ws, root))),
            subtitle: Some(project.clone()),
            ..Look::new("icons/git-branch.svg", name.clone(), c)
        },
        Entry::MergeRequest { title, project, .. } => Look {
            subtitle: Some(project.clone()),
            ..Look::new("icons/git-pull-request.svg", title.clone(), c)
        },
        Entry::Action {
            name, label, run, ..
        } => Look {
            caps: around.keymap.caps(run),
            ..Look::new(
                if *name == "show_diff" { DIFF } else { TERMINAL },
                label.clone(),
                c,
            )
        },
        Entry::Appearance { mode, active } => Look {
            // The mode in force in the accent with a check, as the sidebar's cup is when Keep
            // Awake is on: color alone does not tell it apart.
            accent: *active,
            check: *active,
            icon_color: if *active { c.accent } else { c.muted },
            ..Look::new(appearance_icon(*mode), entry.text(), c)
        },
        Entry::TaskAction { task, action } => task_action_look(*task, *action, around, c),
        Entry::StartTask { project, .. } => Look {
            icon_color: theme::on_accent(c),
            tile: c.accent,
            strong: true,
            subtitle: Some(format!("in {project}")),
            caps: Some(caps(&["⌘", "↩"])),
            ..Look::new("icons/plus.svg", p.start_label(), c)
        },
        Entry::AddDiff { .. } => Look::new(DIFF, entry.text(), c),
        Entry::AddNvim => Look::new("icons/code.svg", entry.text(), c),
        Entry::AddBrowser => Look::new("icons/globe.svg", entry.text(), c),
        Entry::MovePane {
            leaf, title, task, ..
        } => {
            let agent = agent_icon(
                ws.pane(leaf)
                    .and_then(|p| p.status.as_ref())
                    .map(|s| s.app.as_str()),
            );
            Look {
                icon_color: agent.color(c),
                dot: pane_key(ws, leaf).map(|key| c.tint(&key)),
                subtitle: Some(task.clone()),
                ..Look::new(agent.path(), title.clone(), c)
            }
        }
        _ => Look::new(TERMINAL, entry.text(), c),
    }
}

/// A scoped task's action: its icon, and the caps of the command that does the same outside
/// the palette, when there is one.
fn task_action_look(task: u64, action: TaskAction, around: &Around, c: &Chrome) -> Look {
    let (path, color, command) = match action {
        TaskAction::ReviewDiff => (DIFF, c.muted, Some("show_diff")),
        TaskAction::OpenMr => ("icons/git-pull-request.svg", c.muted, None),
        TaskAction::ReplyToAgent => {
            let agent = around
                .workspace
                .tabs
                .iter()
                .find(|t| t.id == task)
                .and_then(|tab| own_agent(around.workspace, tab))
                .and_then(|p| p.status.as_ref())
                .map_or(AgentIcon::Other, |s| agent_icon(Some(&s.app)));
            (agent.path(), agent.color(c), None)
        }
        TaskAction::Shelve => ("icons/archive.svg", c.muted, Some("minimize_pane")),
        TaskAction::Close => ("icons/x.svg", c.muted, Some("close_tab")),
    };
    Look {
        icon_color: color,
        caps: command.and_then(|name| around.keymap.action_caps(name)),
        ..Look::new(path, action.label().to_owned(), c)
    }
}

fn ellipsized() -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// The start row's agent chips: the chosen one ringed in the accent, the others in the hairline.
fn agent_chips(p: &Palette, c: &Chrome) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .gap(px(4.))
        .children(p.agents().iter().enumerate().map(|(i, agent)| {
            let chosen = i == p.agent;
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(CHIP))
                .px(px(8.))
                .border_1()
                .rounded(px(theme::CHIP_RADIUS))
                .when(chosen, |d| d.bg(c.raised).border_color(c.accent))
                .when(!chosen, |d| d.border_color(c.hairline))
                .text_size(px(theme::TEXT_SM))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child(agent.name)
        }))
}

fn entry_row(p: &Palette, entry: &Entry, selected: bool, around: &Around, c: &Chrome) -> Div {
    let look = look(p, entry, around, c);
    let start = matches!(entry, Entry::StartTask { .. });
    div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(ROW))
        .px(px(theme::ROW_INSET))
        .gap(px(10.))
        .rounded(px(theme::RADIUS))
        .when(selected, |d| d.bg(c.raised))
        .text_size(px(theme::TEXT_BODY))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(TILE))
                .rounded(px(theme::CHIP_RADIUS))
                .bg(look.tile)
                .child(icon(look.icon, TILE_ICON, look.icon_color)),
        )
        .children(look.dot.map(|dot| {
            div()
                .flex_none()
                .size(px(theme::PROJECT_DOT))
                .rounded_full()
                .bg(dot)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.))
                .overflow_hidden()
                .child(
                    ellipsized()
                        .font_weight(if look.strong {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if look.accent { c.accent } else { c.text })
                        .child(look.title),
                )
                .children(look.subtitle.map(|s| {
                    ellipsized()
                        .text_size(px(theme::TEXT_SM))
                        .text_color(c.muted)
                        .child(s)
                })),
        )
        .when(start, |d| d.child(agent_chips(p, c)))
        .when(look.check, |d| {
            d.child(icon("icons/check.svg", TILE_ICON, c.accent))
        })
        .children(look.caps.map(|k| theme::kbd(&k, KbdSize::Large, c)))
}

/// The input row: the magnifying glass, the scope chip, the query and the `esc` cap.
fn input_row(p: &Palette, around: &Around, c: &Chrome) -> Div {
    let scope = p.scope().and_then(|id| {
        let ws = around.workspace;
        ws.tabs
            .iter()
            .find(|t| t.id == id)
            .map(|tab| task_title(ws, tab))
    });
    let query = if p.query.is_empty() {
        div()
            .text_color(c.muted)
            .child(match (p.mode, scope.is_some()) {
                (Mode::Add, _) => "Add a pane to this task…",
                (Mode::Commands, true) => "Search this task's actions",
                (Mode::Commands, false) => {
                    "Search tasks, panes, branches, commands, or describe a new task"
                }
            })
    } else {
        div().text_color(c.text).child(format!("{}▏", p.query))
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(INPUT_ROW))
        .px(px(16.))
        .gap(px(10.))
        .border_b_1()
        .border_color(c.divider)
        .child(icon("icons/magnifying-glass.svg", SEARCH_ICON, c.muted))
        .children(scope.map(|title| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(CHIP))
                .px(px(8.))
                .rounded(px(theme::CHIP_RADIUS))
                .bg(c.raised)
                .text_size(px(theme::TEXT_SM))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(title)
        }))
        .child(ellipsized().flex_1().text_size(px(QUERY_TEXT)).child(query))
        .child(theme::kbd(&caps(&["esc"]), KbdSize::Large, c))
}

/// The footer: the keys that apply, as caps.
fn footer(p: &Palette, c: &Chrome) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(FOOTER))
        .px(px(16.))
        .gap(px(16.))
        .border_t_1()
        .border_color(c.hairline)
        .bg(c.window)
        // The panel's corners do not clip its children.
        .rounded_bl(px(theme::OVERLAY_RADIUS - 1.))
        .rounded_br(px(theme::OVERLAY_RADIUS - 1.))
        .text_size(px(theme::TEXT_SM))
        .text_color(c.muted)
        .children(hints(p).iter().map(|&(keys, label)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(theme::kbd(&caps(keys), KbdSize::Large, c))
                .child(label)
        }))
}

fn commands(p: &Palette, around: &Around, c: &Chrome) -> Div {
    let groups = p.groups();
    let sizes: Vec<(Group, usize)> = groups.iter().map(|(g, list)| (*g, list.len())).collect();
    let shown: Vec<&Entry> = groups
        .iter()
        .flat_map(|(_, list)| list.iter().copied())
        .collect();
    let drawn = lines(&sizes, p.selected, ROWS, true);
    let mut list = div().flex().flex_col().p(px(8.));
    let mut group: Option<Div> = None;
    for line in drawn {
        match line {
            Line::Header(g) => {
                list = list.children(group.take());
                group = Some(
                    div().flex().flex_col().gap(px(1.)).child(
                        div()
                            .px(px(theme::ROW_INSET))
                            .py(px(4.))
                            .text_size(px(theme::TEXT_XS))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.muted)
                            .child(group_name(g)),
                    ),
                );
            }
            Line::Row(i) => {
                let row = entry_row(p, shown[i], i == p.selected, around, c);
                group = Some(
                    group
                        .unwrap_or_else(|| div().flex().flex_col().gap(px(1.)))
                        .child(row),
                );
            }
        }
    }
    list = list.children(group).gap(px(10.));
    div()
        .flex()
        .flex_col()
        .child(input_row(p, around, c))
        .child(if shown.is_empty() {
            div().p(px(8.)).child(
                div()
                    .flex()
                    .items_center()
                    .h(px(ROW))
                    .px(px(theme::ROW_INSET))
                    .text_size(px(theme::TEXT_BODY))
                    .text_color(c.muted)
                    .child("No match"),
            )
        } else {
            list
        })
        .child(footer(p, c))
}

fn comment(input: &CommentInput, c: &Chrome) -> Div {
    let text = if input.text.is_empty() {
        div().text_color(c.muted).child("Comment for the agent…")
    } else {
        div()
            .text_color(c.text)
            .child(format!("{}▏", crate::diff::review::sanitize(&input.text)))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .pt(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(format!(
                    "Comment on {}  ·  ⏎ add  ·  ⎋ cancel",
                    input.target
                )),
        )
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .text_size(px(theme::TEXT_BODY))
                .child(text),
        )
}

fn token(input: &TokenInput, c: &Chrome) -> Div {
    let shown = token_shown(input);
    let text = if shown.is_empty() {
        div().text_color(c.muted).child(match input.host {
            None => "gitlab.example.com",
            Some(_) => "glpat-…",
        })
    } else {
        div().text_color(c.text).child(format!("{shown}▏"))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .pt(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(token_prompt(input)),
        )
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .text_size(px(theme::TEXT_BODY))
                .child(text),
        )
        .children(input.problem.clone().map(|problem| {
            div()
                .px(px(14.))
                .pb(px(10.))
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(problem)
        }))
}

fn problems(list: &[Problem], c: &Chrome) -> Div {
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child("Config problems"),
        )
        .children(list.iter().map(|p| {
            let place = p
                .file
                .as_ref()
                .map_or_else(String::new, |file| file.display().to_string());
            div()
                .flex()
                .flex_col()
                .text_size(px(theme::TEXT_XS))
                .when(!place.is_empty(), |d| {
                    d.child(div().text_color(c.muted).child(place))
                })
                .child(div().text_color(c.text).child(p.message.clone()))
        }))
}

/// The palette over the window, on a scrim: a click outside closes it.
pub(crate) fn overlay(
    shown: &Shown,
    around: &Around,
    opened: u64,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Div {
    // It comes down 4 px into its place as it shows; under Reduce motion it only fades.
    let drop = if crate::panes::reduce_motion() {
        0.
    } else {
        4.
    };
    let launcher = matches!(shown, Shown::Commands(_));
    let body = match shown {
        Shown::Commands(p) => commands(p, around, c),
        Shown::Problems(list) => problems(list, c),
        Shown::Comment(input) => comment(input, c),
        Shown::Token(input) => token(input, c),
    };
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(TOP))
        .bg(scrim(c))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|w, _, window, cx| w.close_palette(window, cx)),
        )
        .child(
            theme::overlay(c)
                .id("palette")
                .w(px(WIDTH))
                .shadow(vec![BoxShadow {
                    color: c.shadow,
                    offset: point(px(0.), px(24.)),
                    blur_radius: px(64.),
                    spread_radius: px(0.),
                }])
                // The launcher keeps its rows in view itself; the problems list scrolls.
                .when(!launcher, |d| d.max_h(px(420.)).overflow_y_scroll())
                // A click inside stays inside.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body)
                .relative()
                .with_animation(
                    gpui::ElementId::NamedInteger("palette-in".into(), opened),
                    gpui::Animation::new(crate::motion::Arm::FADE.dur)
                        .with_easing(gpui::ease_out_quint()),
                    move |panel, t| panel.opacity(t).top(px(-drop * (1. - t))),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{Agent, add_entries};
    use crate::theme::chrome;
    use sh1ft_term::Appearance;

    #[test]
    fn headers_never_shift_the_selected_row() {
        let groups = [(Group::Tasks, 2), (Group::Panes, 1), (Group::StartNew, 1)];
        assert_eq!(
            lines(&groups, 0, 8, true),
            [
                Line::Header(Group::Tasks),
                Line::Row(0),
                Line::Row(1),
                Line::Header(Group::Panes),
                Line::Row(2),
                Line::Header(Group::StartNew),
                Line::Row(3),
            ]
        );
    }

    #[test]
    fn the_list_scrolls_with_the_selection_and_keeps_headers() {
        let groups = [(Group::Tasks, 3), (Group::Commands, 20)];
        let drawn = lines(&groups, 12, 8, true);
        assert_eq!(drawn[0], Line::Header(Group::Commands));
        assert_eq!(drawn[1], Line::Row(5));
        assert_eq!(*drawn.last().unwrap(), Line::Row(12));
        assert_eq!(drawn.len(), 9);
        let top = lines(&groups, 2, 8, true);
        assert_eq!(top[0], Line::Header(Group::Tasks));
        assert_eq!(top[1], Line::Row(0));
        assert!(top.contains(&Line::Header(Group::Commands)));
    }

    #[test]
    fn add_mode_draws_no_header() {
        assert_eq!(
            lines(&[(Group::Commands, 2)], 0, 8, false),
            [Line::Row(0), Line::Row(1)]
        );
    }

    fn labels(p: &Palette) -> Vec<&'static str> {
        hints(p).iter().map(|(_, label)| *label).collect()
    }

    #[test]
    fn footer_hints_follow_the_state() {
        let ws = Workspace::default();
        let mut p = Palette::new(Vec::new()).with_agents(vec![Agent {
            command: "claude",
            name: "Claude Code",
        }]);
        assert_eq!(labels(&p), ["Move", "Open", "Actions on a task"]);
        p.type_text("fix");
        assert_eq!(labels(&p), ["Move", "Open", "Actions, or switch agent"]);
        let add = Palette::add(add_entries(&ws, 0));
        assert_eq!(labels(&add), ["Move", "Add"]);
    }

    #[test]
    fn the_scrim_follows_the_side() {
        let dark = chrome(
            &Appearance::default(),
            &sh1ft_config::default_theme(true).ui,
        );
        let s = scrim(&dark);
        assert!((s.a - 0.55).abs() < 0.001);
        let expected: Hsla = Rgba {
            r: 10. / 255.,
            g: 9. / 255.,
            b: 14. / 255.,
            a: 0.55,
        }
        .into();
        assert_eq!(s, expected);
        let t = sh1ft_config::default_theme(false);
        let light = chrome(
            &crate::appearance::appearance_from(&sh1ft_config::Config::default(), &t),
            &t.ui,
        );
        let s = scrim(&light);
        assert!((s.a - 0.22).abs() < 0.001);
        assert_eq!(Hsla { a: 1., ..s }, light.text);
    }

    #[test]
    fn every_group_has_a_sentence_case_header() {
        assert_eq!(group_name(Group::MergeRequests), "Merge requests");
        assert_eq!(group_name(Group::StartNew), "Start something new");
    }

    #[test]
    fn a_task_action_shows_the_caps_of_its_command() {
        let ws = Workspace::default();
        let keymap = KeymapView::from_config(&sh1ft_config::Config::default());
        let around = Around {
            workspace: &ws,
            keymap: &keymap,
            home: Path::new("/"),
        };
        let c = chrome(&Appearance::default(), &Default::default());
        let close = task_action_look(1, TaskAction::Close, &around, &c);
        assert_eq!(close.caps, keymap.action_caps("close_tab"));
        assert!(close.caps.is_some());
        let reply = task_action_look(1, TaskAction::ReplyToAgent, &around, &c);
        assert_eq!(reply.caps, None);
        assert_eq!(reply.icon, AgentIcon::Other.path());
    }

    #[test]
    fn the_start_row_has_an_accent_tile_and_cmd_enter_caps() {
        let ws = Workspace::default();
        let keymap = KeymapView::from_config(&sh1ft_config::Config::default());
        let around = Around {
            workspace: &ws,
            keymap: &keymap,
            home: Path::new("/"),
        };
        let c = chrome(&Appearance::default(), &Default::default());
        let mut p = Palette::new(Vec::new())
            .with_agents(vec![Agent {
                command: "claude",
                name: "Claude Code",
            }])
            .starting_in("/w/vaulnaire-booking".into(), "vaulnaire-booking".into());
        p.type_text("fix the login");
        let start = p.start_row().unwrap().clone();
        let look = look(&p, &start, &around, &c);
        assert_eq!(look.tile, c.accent);
        assert_eq!(look.icon_color, theme::on_accent(&c));
        assert!(look.strong);
        assert_eq!(look.title, "Start a task: fix the login");
        assert_eq!(look.subtitle.as_deref(), Some("in vaulnaire-booking"));
        assert_eq!(look.caps, Some(caps(&["⌘", "↩"])));
    }

    #[test]
    fn the_launcher_sizes_follow_the_spec() {
        assert_eq!(
            (WIDTH, TOP, INPUT_ROW, ROW, FOOTER),
            (680., 120., 52., 40., 36.)
        );
        assert_eq!((TILE, CHIP, theme::OVERLAY_RADIUS), (24., 24., 12.));
    }
}
