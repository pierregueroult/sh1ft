//! The terminals view: tabs in folders, as Dia draws its tab groups. An open folder is a card
//! holding its tabs; a folded one, a single row. Tabs whose folder is not known sit loose below.

use std::path::PathBuf;

use gpui::{Context, Hsla, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px};

use super::{ICON, ROW, chevron, dot, icon, is_open, mark, opens_by_default};
use crate::sections::{self, FolderGroup};
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::{SidebarPrefs, Workspace, display_title};

/// A tab's indent in its folder: its mark sits under the folder's name.
const CHILD: f32 = ICON + 8.;

pub(super) fn terminals(
    workspace: &Workspace,
    open: &SidebarPrefs,
    pulse: Option<usize>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    for group in sections::folder_groups(workspace) {
        if group.repo.is_none() {
            let loose = group.checkouts.into_iter().flat_map(|c| c.tabs);
            out.extend(
                loose.map(|i| tab_row(workspace, i, 0., false, pulse, c, cx).into_any_element()),
            );
        } else {
            out.push(folder(workspace, group, open, pulse, c, cx).into_any_element());
        }
    }
    out
}

/// A folder's card: its row, then its tabs, split by worktree when more than one is open. A
/// folded folder still shows its selected tab, as Arc does, so the tab on screen is never lost.
fn folder(
    workspace: &Workspace,
    group: FolderGroup,
    open: &SidebarPrefs,
    pulse: Option<usize>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = group
        .repo
        .as_deref()
        .map_or(String::new(), |r| r.display().to_string());
    let key = format!("folder:{path}");
    let shown = is_open(open, &key, opens_by_default(&key));
    let label = sections::folder_label(group.folder.as_deref(), home.as_deref());
    let selected = |i: usize| workspace.selected == Some(workspace.tabs[i].id);
    let split = shown && group.checkouts.len() > 1;
    // A folded folder says when something inside waits for the user.
    let all: Vec<usize> = group
        .checkouts
        .iter()
        .flat_map(|c| c.tabs.clone())
        .collect();
    let waiting = (!shown)
        .then(|| sections::waiting(workspace, &all))
        .flatten();
    // Its `+` opens a tab in the one checkout it shows, else in the repository's main folder.
    let target = match group.checkouts.as_slice() {
        [only] => only.checkout.clone(),
        _ => None,
    }
    .or_else(|| group.folder.clone());
    let mut rows: Vec<gpui::AnyElement> = Vec::new();
    for (n, checkout) in group.checkouts.into_iter().enumerate() {
        let tabs: Vec<usize> = checkout
            .tabs
            .into_iter()
            .filter(|&i| shown || selected(i))
            .collect();
        if tabs.is_empty() {
            continue;
        }
        let mut indent = CHILD;
        if split {
            // The branch says which worktree it is; its folder when git says nothing.
            let name = checkout.branch.clone().unwrap_or_else(|| {
                sections::folder_label(checkout.checkout.as_deref(), home.as_deref())
            });
            rows.push(worktree_row(&path, n, name, c).into_any_element());
            indent += CHILD;
        }
        rows.extend(
            tabs.into_iter()
                .map(|i| tab_row(workspace, i, indent, true, pulse, c, cx).into_any_element()),
        );
    }
    let card = shown || !rows.is_empty();
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(2.))
        .when(card, |d| {
            d.my(px(3.))
                .p(px(3.))
                .rounded(px(theme::RADIUS + 3.))
                .bg(c.card)
        })
        .child(folder_row(
            FolderRow {
                key,
                label,
                tint: c.tint(&path),
                open: shown,
                on_card: card,
                waiting,
                target,
            },
            c,
            cx,
        ))
        .children(rows)
}

/// A hover or selection over a card: a step above the card's own fill.
fn lift(c: &Chrome, on_card: bool, selected: bool) -> Hsla {
    match (on_card, selected) {
        (true, true) => c.card_selected,
        (true, false) => {
            let mut lift = c.card_selected;
            lift.a = 0.5;
            lift
        }
        (false, true) => c.selected,
        (false, false) => c.hover,
    }
}

struct FolderRow<'a> {
    key: String,
    label: String,
    tint: Hsla,
    open: bool,
    on_card: bool,
    /// The most urgent state waiting inside, shown while folded.
    waiting: Option<&'a str>,
    /// Where its `+` opens a tab.
    target: Option<PathBuf>,
}

fn folder_row(row: FolderRow, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> impl IntoElement {
    let FolderRow {
        key,
        label,
        tint,
        open,
        on_card,
        waiting,
        target,
    } = row;
    let toggle = key.clone();
    let group = SharedString::from(format!("row-{key}"));
    let hover = lift(c, on_card, false);
    let plus = target.map(|folder| {
        div()
            .id(SharedString::from(format!("new-in-{key}")))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::CHIP_RADIUS))
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            .hover(|s| s.bg(c.hover))
            .on_click(cx.listener(move |w, _, window, cx| {
                cx.stop_propagation();
                w.new_tab_in(folder.clone(), window, cx);
            }))
            .child(icon("icons/plus.svg", 12., c.muted))
    });
    div()
        .id(SharedString::from(key))
        .group(group)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .h(px(ROW))
        .px(px(theme::ROW_INSET))
        .rounded(px(theme::RADIUS))
        .text_color(c.text)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(cx.listener(move |w, _, _, cx| w.toggle_section(&toggle, cx)))
        .child(icon(
            if open {
                "icons/folder-open.svg"
            } else {
                "icons/folder.svg"
            },
            ICON,
            tint,
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label),
        )
        .child(chevron(open, c.muted))
        .child(div().flex_1())
        .children(waiting.map(|state| mark(dot(c, Some(state), None))))
        .children(plus)
}

/// One worktree's name inside its repository's folder.
fn worktree_row(repo: &str, n: usize, name: String, c: &Chrome) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("worktree:{repo}:{n}")))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .h(px(26.))
        .pl(px(theme::ROW_INSET + CHILD))
        .pr(px(theme::ROW_INSET))
        .text_size(px(theme::TEXT_XS))
        .text_color(c.muted)
        .child(icon("icons/git-branch.svg", ICON - 2., c.muted))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(name),
        )
}

fn tab_row(
    workspace: &Workspace,
    i: usize,
    indent: f32,
    on_card: bool,
    pulse: Option<usize>,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> impl IntoElement {
    let tab = &workspace.tabs[i];
    let selected = workspace.selected == Some(tab.id);
    let status = workspace.tab_status(tab);
    let focused = workspace.tab_pane(tab);
    let state = status.map(|s| s.state.as_str());
    let select = tab.focused.clone();
    // The card's terminal, also when its diff pane has the focus.
    let close = focused.map_or_else(|| tab.focused.clone(), |p| p.address.clone());
    let group = format!("tab-{i}");
    let (hover, pick) = (lift(c, on_card, false), lift(c, on_card, true));
    div()
        .id(("tab", i))
        .flex_none()
        .group(group.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .h(px(ROW))
        .pl(px(theme::ROW_INSET + indent))
        .pr(px(theme::ROW_INSET))
        .rounded(px(theme::RADIUS))
        .text_color(if selected { c.text } else { c.muted })
        .when(selected, |row| row.bg(pick))
        .hover(move |row| row.bg(if selected { pick } else { hover }))
        .cursor_pointer()
        .on_click(cx.listener(move |w, _, window, cx| w.select_address(&select, window, cx)))
        .child(mark(dot(
            c,
            state,
            pulse.filter(|_| state == Some("working")),
        )))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .children(focused.map(|pane| display_title(pane, None))),
        )
        .child(
            div()
                .id(("close", i))
                .flex_none()
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::CHIP_RADIUS))
                .opacity(0.)
                .group_hover(group, |s| s.opacity(1.))
                .hover(|s| s.bg(c.hover))
                .on_click(cx.listener(move |w, _, window, cx| {
                    cx.stop_propagation();
                    w.close_address(&close, window, cx);
                }))
                .child(icon("icons/x.svg", 12., c.muted)),
        )
}
