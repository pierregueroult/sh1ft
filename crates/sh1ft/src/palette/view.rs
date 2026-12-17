//! How the palette draws: its rows, the command list, the comment and token inputs, the config
//! problems, and the overlay that holds them over the window.

use gpui::{Context, Div, div, prelude::*, px};
use sh1ft_config::Problem;

use super::{CommentInput, Entry, Mode, Palette, Shown, TokenInput, token_prompt, token_shown};
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;

/// Rows shown at once; the list scrolls with the selection.
const ROWS: usize = 10;

fn row(c: &Chrome, selected: bool) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(theme::CHIP_RADIUS))
        .text_size(px(theme::TEXT_BODY))
        .when(selected, |d| d.bg(c.hover))
}

fn entry_row(p: &Palette, entry: &Entry, selected: bool, c: &Chrome) -> Div {
    let (label, detail) = match entry {
        Entry::Action { label, binding, .. } => (label.clone(), binding.clone()),
        Entry::StartTask { project, .. } => (p.start_label(), Some(format!("in {project}"))),
        Entry::Tab { title, folder, .. } => (title.clone(), folder.clone()),
        Entry::MovePane { title, task, .. } => (title.clone(), Some(task.clone())),
        other => (other.text(), None),
    };
    // The mode in force in the accent, as the sidebar's cup is when Keep Awake is on.
    let active = matches!(entry, Entry::Appearance { active: true, .. });
    row(c, selected)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(if active { c.accent } else { c.text })
                .child(label),
        )
        .children(detail.map(|d| {
            div()
                .flex_none()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child(d)
        }))
}

fn commands(p: &Palette, c: &Chrome) -> Div {
    let shown = p.shown();
    let start = p.selected.saturating_sub(ROWS - 1);
    let input = if p.query.is_empty() {
        div().text_color(c.muted).child(match p.mode {
            Mode::Commands => "Run a command or go to a tab…",
            Mode::Add => "Add a pane to this task…",
        })
    } else {
        div().text_color(c.text).child(format!("{}▏", p.query))
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.))
                .py(px(10.))
                .border_b_1()
                .border_color(c.hairline)
                .text_size(px(theme::TEXT_BODY))
                .child(input),
        )
        .child(
            div()
                .p(px(6.))
                .flex()
                .flex_col()
                .when(shown.is_empty(), |d| {
                    d.child(row(c, false).text_color(c.muted).child("No match"))
                })
                .children(
                    shown
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(ROWS)
                        .map(|(i, e)| entry_row(p, e, i == p.selected, c)),
                ),
        )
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

/// The palette over the window: a click outside closes it.
pub(crate) fn overlay(shown: &Shown, c: &Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let body = match shown {
        Shown::Commands(p) => commands(p, c),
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
        .pt(px(72.))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|w, _, window, cx| w.close_palette(window, cx)),
        )
        .child(
            theme::overlay(c)
                .id("palette")
                .w(px(560.))
                .max_h(px(420.))
                .overflow_y_scroll()
                // A click inside stays inside.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body),
        )
}
