//! The diff pane's view: the file list, then the selected file's hunks with the
//! comments under their lines. Git runs on the background executor, never on the UI thread.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    App, Context, FocusHandle, Focusable, HighlightStyle, Render, ScrollStrategy, StyledText,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use sh1ft_git::{Diff, FileStatus, GitError, Limits, LineKind, Task};
use sh1ft_hc::Status;

use super::review::{self, Comment, format_comments};
use super::{DiffState, NextFile, NextHunk, NextLine, PrevFile, PrevHunk, PrevLine, Refresh};
use crate::theme::{self, Chrome, KbdSize};

/// The keys the footer lists, most used first: a narrow pane drops whole hints from the end.
const HINTS: [(&[&str], &str); 7] = [
    (&["c"], "comment"),
    (&["r"], "send to agent"),
    (&["n", "p"], "hunk"),
    (&["j", "k"], "file"),
    (&["↑", "↓"], "line"),
    (&["m"], "open MR"),
    (&["g"], "refresh"),
];

/// The notice while the merge request is being opened.
pub const OPENING_MR: &str = "Opening the merge request…";

/// What the bar says once the terminal is gone.
pub const TERMINAL_CLOSED: &str = "terminal closed";

/// Files shown at once in the list before it scrolls.
const FILE_ROWS: f32 = 8.;

/// One row of the selected file's body.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Hunk(usize),
    Line(usize, usize),
    /// A comment, by its index in the state's list.
    Comment(usize),
    /// A comment whose line the diff no longer shows, with its place.
    Earlier(usize),
    Message(&'static str),
}

/// The group heading of the comments whose line or file is gone.
const EARLIER: &str = "Earlier comments";

/// The notice lines under the bar: a send's notice (a refusal) first, so a stale read error never
/// hides it; "reading" only when nothing else is to say.
fn notice_lines(error: Option<&str>, notice: Option<&str>, loading: bool) -> Vec<String> {
    let mut lines: Vec<String> = notice.into_iter().chain(error).map(str::to_owned).collect();
    if lines.is_empty() && loading {
        lines.push("Reading the diff…".to_owned());
    }
    lines
}

/// The diff bar's muted line: what the diff is against, whether the terminal still runs, the
/// comments waiting. The line counts follow it in their own colors ([`DiffView::bar_counts`]).
fn bar_line(base_branch: Option<&str>, live: bool, comments: usize) -> String {
    let mut parts = vec![base_branch.map_or_else(
        || "uncommitted changes".to_owned(),
        |name| format!("against {}", review::sanitize(name)),
    )];
    if !live {
        parts.push(TERMINAL_CLOSED.to_owned());
    }
    parts.extend(comment_count(comments));
    parts.join(" · ")
}

/// How many comments wait to be sent, for the bar.
fn comment_count(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 comment".to_owned()),
        n => Some(format!("{n} comments")),
    }
}

pub struct DiffView {
    state: DiffState,
    /// The folder the diff is asked for: resolved again on each refresh (the agent may switch
    /// branches).
    cwd: PathBuf,
    task: Option<Task>,
    loading: bool,
    /// Why the diff could not be read.
    error: Option<String>,
    /// The notice under the bar: a refused send, a send under way.
    notice: Option<String>,
    status: Option<Status>,
    /// The terminal still runs: send and open MR act.
    live: bool,
    /// Comments being sent: the first `n` of the list.
    sending: Option<usize>,
    /// A merge request is being opened (`m`): another waits for its end.
    opening_mr: bool,
    /// Counts the refreshes: an older one's answer is dropped.
    generation: u64,
    /// Files whose hunks are being loaded.
    loading_hunks: HashSet<String>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    refreshing: Option<gpui::Task<()>>,
}

fn state_of(status: Option<&Status>) -> Option<&str> {
    status.map(|s| s.state.as_str())
}

impl DiffView {
    /// A view of the task of `cwd` beside `terminal`, its diff computed at once.
    pub fn new(
        terminal: &str,
        cwd: PathBuf,
        status: Option<Status>,
        cx: &mut Context<Self>,
    ) -> DiffView {
        let mut view = DiffView {
            state: DiffState::new(
                terminal,
                Diff {
                    base: None,
                    base_branch: None,
                    files: Vec::new(),
                    on_demand: false,
                },
            ),
            cwd,
            task: None,
            loading: false,
            error: None,
            notice: None,
            status,
            live: true,
            sending: None,
            opening_mr: false,
            generation: 0,
            loading_hunks: HashSet::new(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            refreshing: None,
        };
        view.refresh(cx);
        view
    }

    pub fn state(&self) -> &DiffState {
        &self.state
    }

    pub fn comments(&self) -> &[Comment] {
        &self.state.comments
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The notice lines, in their order on screen.
    pub fn notices(&self) -> Vec<String> {
        notice_lines(self.error.as_deref(), self.notice.as_deref(), self.loading)
    }

    /// The diff is being computed.
    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn live(&self) -> bool {
        self.live
    }

    pub fn terminal(&self) -> &str {
        &self.state.terminal
    }

    /// Computes the diff again, off the UI thread; comments and the selected file stay.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.loading = true;
        self.loading_hunks.clear();
        let cwd = self.cwd.clone();
        let work = cx.background_spawn(async move {
            let task = sh1ft_git::resolve(&cwd)?;
            let diff = sh1ft_git::diff(&task, &Limits::DEFAULT)?;
            Ok::<_, GitError>((task, diff))
        });
        self.refreshing = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |view, cx| view.loaded(generation, result, cx));
        }));
        cx.notify();
    }

    fn loaded(
        &mut self,
        generation: u64,
        result: Result<(Task, Diff), GitError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        self.refreshing = None;
        match result {
            Ok((task, diff)) => {
                self.error = None;
                self.task = Some(task);
                self.state.replace_diff(diff);
                self.ensure_hunks(cx);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Loads the selected file's hunks when the diff left them out (over its limits).
    fn ensure_hunks(&mut self, cx: &mut Context<Self>) {
        let (Some(task), Some(file)) = (self.task.clone(), self.state.current_file()) else {
            return;
        };
        if file.hunks.is_some() || file.binary || file.too_large {
            return;
        }
        if !self.loading_hunks.insert(file.path.clone()) {
            return;
        }
        let path = file.path.clone();
        let old_path = file.old_path.clone();
        let base = self.state.diff.base.clone();
        let generation = self.generation;
        let shown = path.clone();
        let work = cx.background_spawn(async move {
            sh1ft_git::file_hunks(&task, base.as_deref(), &path, old_path.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(hunks) => view.state.set_hunks(&shown, hunks),
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The terminal's status and whether it still runs, from the workspace. A move to `done`
    /// refreshes: the agent finished a turn.
    pub fn set_terminal(&mut self, status: Option<Status>, live: bool, cx: &mut Context<Self>) {
        let done = |s: Option<&Status>| state_of(s) == Some("done");
        let finished_turn = live && done(status.as_ref()) && !done(self.status.as_ref());
        if self.status != status || self.live != live {
            self.status = status;
            self.live = live;
            cx.notify();
        }
        if finished_turn {
            self.refresh(cx);
        }
    }

    /// Adds a comment on the line under the cursor.
    pub fn add_comment(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let added = self.state.add_comment(text);
        if added {
            cx.notify();
        }
        added
    }

    /// Where a new comment goes, as the comment input names it: `path:line`, or the path.
    pub fn cursor_label(&self) -> Option<String> {
        let file = self.state.current_file()?;
        Some(match self.state.current_line().and_then(review::line_no) {
            Some(n) => format!("{}:{n}", review::reveal(&file.path).0),
            None => review::reveal(&file.path).0,
        })
    }

    /// The text to send and how many comments it holds; `None` with nothing to send, a send
    /// under way, or the terminal gone.
    pub fn begin_send(&mut self, cx: &mut Context<Self>) -> Option<(String, usize)> {
        if !self.live || self.sending.is_some() || self.state.comments.is_empty() {
            return None;
        }
        let n = self.state.comments.len();
        self.sending = Some(n);
        self.notice = Some(match n {
            1 => "Sending 1 comment…".to_owned(),
            n => format!("Sending {n} comments…"),
        });
        cx.notify();
        Some((format_comments(&self.state.comments), n))
    }

    /// The send's end: the comments sent go, or all stay with the refusal in a notice.
    pub fn send_done(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        let Some(n) = self.sending.take() else {
            return;
        };
        match result {
            Ok(()) => {
                let n = n.min(self.state.comments.len());
                self.state.comments.drain(..n);
                self.notice = None;
            }
            Err(message) => self.notice = Some(message),
        }
        cx.notify();
    }

    /// `m`: the folder to open the merge request from, a notice saying so; `None` while one
    /// is being opened or once the terminal is gone.
    pub fn begin_mr(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        if !self.live || self.opening_mr {
            return None;
        }
        self.opening_mr = true;
        self.notice = Some(OPENING_MR.to_owned());
        cx.notify();
        Some(self.cwd.clone())
    }

    /// The merge request's end: `notice` as a notice (a refusal), or none.
    pub fn mr_done(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.opening_mr = false;
        self.notice = notice;
        cx.notify();
    }

    /// A merge request is being opened.
    pub fn opening_mr(&self) -> bool {
        self.opening_mr
    }

    /// Shows `notice` under the bar.
    pub fn set_notice(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.notice = notice;
        cx.notify();
    }

    fn moved(&mut self, moved: bool, cx: &mut Context<Self>) {
        if !moved {
            return;
        }
        self.ensure_hunks(cx);
        if let Some(row) = self.rows().iter().position(|r| self.is_cursor(*r)) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn is_cursor(&self, row: Row) -> bool {
        row == Row::Line(self.state.hunk, self.state.line)
    }

    /// The selected file's rows: comments on the whole file, then each hunk's header and lines
    /// with their comments below them.
    fn rows(&self) -> Vec<Row> {
        let placed = self.state.place_comments();
        let mut rows = self.file_rows(&placed);
        if !placed.earlier.is_empty() {
            rows.push(Row::Message(EARLIER));
            rows.extend(placed.earlier.iter().map(|i| Row::Earlier(*i)));
        }
        rows
    }

    /// The selected file's own rows, its comments under their lines.
    fn file_rows(&self, placed: &super::Placed) -> Vec<Row> {
        let Some(file) = self.state.current_file() else {
            return vec![Row::Message(if self.loading {
                "Reading the diff…"
            } else {
                "No changes"
            })];
        };
        let mut rows: Vec<Row> = placed.on_file.iter().map(|i| Row::Comment(*i)).collect();
        if file.binary {
            rows.push(Row::Message("binary"));
            return rows;
        }
        if file.too_large {
            rows.push(Row::Message("too large to show"));
            return rows;
        }
        let Some(hunks) = file.hunks.as_ref() else {
            rows.push(Row::Message("Loading this file…"));
            return rows;
        };
        let mut under: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (at, i) in &placed.on_line {
            under.entry(*at).or_default().push(*i);
        }
        for (h, hunk) in hunks.iter().enumerate() {
            rows.push(Row::Hunk(h));
            for l in 0..hunk.lines.len() {
                rows.push(Row::Line(h, l));
                if let Some(comments) = under.get(&(h, l)) {
                    rows.extend(comments.iter().map(|i| Row::Comment(*i)));
                }
            }
        }
        rows
    }

    /// What the pane's bar says under `Diff`: `against <branch>` (or `uncommitted changes`),
    /// whether the terminal still runs, the comments waiting.
    pub fn bar_sub(&self) -> String {
        bar_line(
            self.state.diff.base_branch.as_deref(),
            self.live,
            self.state.comments.len(),
        )
    }

    /// Lines added and removed over every file; `None` while the diff has no file.
    pub fn bar_counts(&self) -> Option<(u32, u32)> {
        let files = &self.state.diff.files;
        (!files.is_empty()).then(|| {
            files.iter().fold((0u32, 0u32), |(a, r), f| {
                (a.saturating_add(f.added), r.saturating_add(f.removed))
            })
        })
    }

    /// The bar's file arrows: the next file, or the previous one.
    pub fn step_file(&mut self, forward: bool, cx: &mut Context<Self>) {
        let moved = if forward {
            self.state.next_file()
        } else {
            self.state.prev_file()
        };
        self.moved(moved, cx);
    }

    fn file_list(&self, c: &Chrome, line_h: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.state.diff.files.iter().enumerate().map(|(i, file)| {
            let selected = i == self.state.file;
            let name = match (&file.old_path, file.status) {
                (Some(old), FileStatus::Renamed) => format!(
                    "{} → {}",
                    review::reveal(old).0,
                    review::reveal(&file.path).0
                ),
                _ => review::reveal(&file.path).0,
            };
            div()
                .id(("diff-file", i))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .h(px(line_h))
                .px(px(12.))
                .when(selected, |row| row.bg(c.raised))
                .hover(|row| row.bg(c.hover))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.state.select_file(i);
                    view.moved(true, cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .w(px(10.))
                        .text_color(c.accent)
                        .child(if selected { "▸" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(name),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(c.count(file.added, c.added()))
                        .child(format!("+{}", file.added)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(c.count(file.removed, c.removed()))
                        .child(format!("-{}", file.removed)),
                )
        });
        div()
            .id("diff-files")
            .flex_none()
            .max_h(px(line_h * FILE_ROWS))
            .overflow_y_scroll()
            .py(px(4.))
            .border_b_1()
            .border_color(c.hairline)
            .children(rows)
    }

    fn row(
        &self,
        row: Row,
        i: usize,
        c: &Chrome,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let base = div()
            .id(("diff-row", i))
            .h(px(line_h))
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .px(px(12.))
            .whitespace_nowrap()
            .overflow_hidden();
        match row {
            Row::Message(text) => base.text_color(c.muted).child(text).into_any_element(),
            Row::Hunk(h) => {
                let header = self
                    .state
                    .hunks()
                    .get(h)
                    .map(|hunk| review::reveal(&hunk.header).0)
                    .unwrap_or_default();
                base.text_color(c.muted).child(header).into_any_element()
            }
            Row::Comment(n) | Row::Earlier(n) => {
                let text = self
                    .state
                    .comments
                    .get(n)
                    .map(|comment| {
                        let text = review::sanitize(&comment.text);
                        if !matches!(row, Row::Earlier(_)) {
                            return text;
                        }
                        let path = review::reveal(&comment.path).0;
                        match comment.line_no {
                            Some(no) => format!("{path}:{no} {text}"),
                            None => format!("{path} {text}"),
                        }
                    })
                    .unwrap_or_default();
                base.gap(px(6.))
                    .pl(px(44.))
                    .text_color(c.accent)
                    .child("●")
                    .child(format!("comment: {text}"))
                    .into_any_element()
            }
            Row::Line(h, l) => {
                let Some(line) = self.state.hunks().get(h).and_then(|hunk| hunk.lines.get(l))
                else {
                    return base.into_any_element();
                };
                let (sign, color, wash) = match line.kind {
                    LineKind::Added => ("+", c.added(), Some(c.added_bg)),
                    LineKind::Removed => ("-", c.removed(), Some(c.removed_bg)),
                    LineKind::Context => (" ", c.text, None),
                };
                let cursor = self.is_cursor(row);
                let number = review::line_no(line)
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                let (text, marks) = line_shown(&line.text);
                let marker = HighlightStyle {
                    color: Some(c.danger),
                    ..HighlightStyle::default()
                };
                let text = StyledText::new(text)
                    .with_highlights(marks.into_iter().map(|range| (range, marker)));
                base.gap(px(8.))
                    .when_some(wash, |row, wash| row.bg(wash))
                    .when(cursor, |row| row.bg(c.raised))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.state.select_line(h, l);
                        cx.notify();
                        window.dispatch_action(Box::new(super::Comment), cx);
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(32.))
                            .flex()
                            .justify_end()
                            .text_color(c.muted)
                            .child(number),
                    )
                    .child(div().flex_none().text_color(color).child(sign))
                    .child(div().text_color(color).child(text))
                    .into_any_element()
            }
        }
    }
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::current(cx);
        let (_, line_h) = sh1ft_term::cell_size(window, cx);
        let line_h = f32::from(line_h).max(16.);
        let font = cx
            .try_global::<sh1ft_term::Appearance>()
            .map(|a| (a.font_family.clone(), a.font_size));
        let notices = self.notices();
        let rows = self.rows();
        let count = rows.len();
        div()
            .id("diff-view")
            .track_focus(&self.focus)
            .key_context("DiffView")
            .on_action(cx.listener(|v, _: &NextFile, _, cx| {
                let moved = v.state.next_file();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &PrevFile, _, cx| {
                let moved = v.state.prev_file();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &NextHunk, _, cx| {
                let moved = v.state.next_hunk();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &PrevHunk, _, cx| {
                let moved = v.state.prev_hunk();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &NextLine, _, cx| {
                let moved = v.state.next_line();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &PrevLine, _, cx| {
                let moved = v.state.prev_line();
                v.moved(moved, cx)
            }))
            .on_action(cx.listener(|v, _: &Refresh, _, cx| v.refresh(cx)))
            .size_full()
            .flex()
            .flex_col()
            // Under the pane bar: only the card's bottom corners, as a terminal's.
            .rounded_b(px(theme::PANE_RADIUS))
            .bg(c.card)
            .text_color(c.text)
            .text_size(px(theme::TEXT_BODY))
            .children(notices.into_iter().map(|text| {
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(4.))
                    .border_b_1()
                    .border_color(c.hairline)
                    .text_size(px(theme::TEXT_XS))
                    .text_color(c.muted)
                    .child(review::sanitize(&text))
            }))
            .when(!self.state.diff.files.is_empty(), |d| {
                d.child(self.file_list(&c, line_h, cx))
            })
            .child(
                uniform_list(
                    "diff-rows",
                    count,
                    cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                        let c = theme::current(cx);
                        let rows = view.rows();
                        range
                            .filter_map(|i| rows.get(i).map(|row| (i, *row)))
                            .map(|(i, row)| view.row(row, i, &c, line_h, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1()
                .min_h_0()
                .py(px(4.))
                .map(|list| match &font {
                    Some((family, size)) => list.font_family(family.clone()).text_size(px(*size)),
                    None => list,
                })
                .track_scroll(self.scroll.clone()),
            )
            .child(footer(&c))
    }
}

/// The footer's padding above and below its line of hints.
const FOOTER_PAD_Y: f32 = 6.;

/// The keys of the pane, as caps like everywhere else a shortcut shows.
fn footer(c: &Chrome) -> impl IntoElement {
    // One line high: hints that do not fit wrap under it, out of sight, whole.
    div()
        .flex_none()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.))
        .gap_y(px(FOOTER_PAD_Y))
        .h(px(KbdSize::Small.px() + 2. * FOOTER_PAD_Y))
        .px(px(12.))
        .py(px(FOOTER_PAD_Y))
        .overflow_hidden()
        .border_t_1()
        .border_color(c.hairline)
        .text_size(px(theme::TEXT_XS))
        .text_color(c.muted)
        .children(HINTS.iter().map(|&(keys, label)| {
            let parts: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .whitespace_nowrap()
                .child(theme::kbd(&parts, KbdSize::Small, c))
                .child(label)
        }))
}

/// A diff line as the view draws it: tabs as four spaces, controls gone, and what reorders the
/// text or breaks the line shown as a marker; with the markers' byte ranges.
fn line_shown(text: &str) -> (String, Vec<Range<usize>>) {
    review::reveal(&text.replace('\t', "    "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_shows_above_an_earlier_error() {
        let refusal = "Not sent: the agent waits for an answer (blocked). Comments kept.";
        assert_eq!(
            notice_lines(Some("git failed"), Some(refusal), false),
            vec![refusal.to_owned(), "git failed".to_owned()]
        );
        assert_eq!(notice_lines(None, None, true), vec!["Reading the diff…"]);
        assert_eq!(
            notice_lines(Some("git failed"), None, true),
            vec!["git failed"]
        );
        assert!(notice_lines(None, None, false).is_empty());
    }

    #[test]
    fn the_bar_says_what_the_diff_is_against() {
        assert_eq!(bar_line(Some("main"), true, 2), "against main · 2 comments");
        assert_eq!(bar_line(None, true, 0), "uncommitted changes");
        assert_eq!(
            bar_line(Some("trunk"), false, 1),
            format!("against trunk · {TERMINAL_CLOSED} · 1 comment")
        );
        assert_eq!(bar_line(Some("a\x1b[2Jb"), true, 0), "against a[2Jb");
    }

    #[test]
    fn a_diff_line_shows_its_bidi_controls_as_markers() {
        let (text, marks) = line_shown("\treturn\u{202e} 0;");
        assert_eq!(text, "    return<U+202E> 0;");
        assert_eq!(marks.len(), 1);
        assert_eq!(&text[marks[0].clone()], "<U+202E>");
    }

    #[test]
    fn the_header_counts_the_comments() {
        assert_eq!(comment_count(0), None);
        assert_eq!(comment_count(1).as_deref(), Some("1 comment"));
        assert_eq!(comment_count(2).as_deref(), Some("2 comments"));
    }
}
