//! The pinned terminals: a row of tiles above the view switch, in both views.

use gpui::{
    Context, IntoElement, MouseButton, ParentElement, SharedString, Styled, div, prelude::*, px,
};

use super::dot;
use crate::sections;
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;
use crate::workspace::Workspace;

/// The most tiles in a row.
const PER_ROW: usize = 4;
const TILE_HEIGHT: f32 = 44.;
const GAP: f32 = 6.;

/// None without pins. Left click opens a pin, right click unpins it.
pub(super) fn pins(
    workspace: &Workspace,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Option<impl IntoElement> {
    if workspace.pins.is_empty() {
        return None;
    }
    let selected = workspace.pin_of_selected();
    let mut tiles: Vec<gpui::AnyElement> = Vec::new();
    for (i, pin) in workspace.pins.iter().enumerate() {
        let label = crate::pins::label(&pin.recipe);
        let running = workspace.pin_running(i);
        let tab = pin
            .address
            .as_deref()
            .and_then(|a| workspace.tab_of(a))
            .and_then(|t| workspace.tabs.iter().position(|x| x.id == t.id));
        let waiting = tab.and_then(|t| sections::waiting(workspace, &[t]));
        let active = selected == Some(i);
        let tile = div()
            .id(SharedString::from(format!("pin-{i}")))
            .relative()
            // A row's tiles share its width, as Dia's favorites.
            .flex_1()
            .min_w_0()
            .h(px(TILE_HEIGHT))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(1.))
            .rounded(px(theme::RADIUS))
            .bg(if active { c.card_selected } else { c.card })
            .when(!running, |t| t.opacity(0.5))
            .cursor_pointer()
            .hover(|s| s.bg(c.card_selected))
            .on_click(cx.listener(move |w, _, window, cx| w.open_pin(i, window, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |w, _, window, cx| w.unpin(i, window, cx)),
            )
            .child(
                div()
                    .text_size(px(theme::TEXT_BODY))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(c.tint(&label))
                    .child(sections::initials(&label)),
            )
            .child(
                div()
                    .max_w_full()
                    .px(px(4.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(theme::TEXT_XS))
                    .text_color(c.muted)
                    .child(label),
            )
            .children(waiting.map(|state| {
                div()
                    .absolute()
                    .top(px(5.))
                    .right(px(5.))
                    .child(dot(c, Some(state), None))
            }));
        tiles.push(tile.into_any_element());
    }
    let mut tiles = tiles.into_iter();
    let rows = row_sizes(workspace.pins.len()).into_iter().map(|size| {
        div()
            .flex()
            .flex_row()
            .gap(px(GAP))
            .children(tiles.by_ref().take(size).collect::<Vec<_>>())
    });
    Some(
        div()
            .flex_none()
            .px(px(theme::SIDEBAR_INSET))
            .pb(px(8.))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .children(rows.collect::<Vec<_>>()),
    )
}

/// How many tiles each row holds: as few rows as fit `PER_ROW`, filled evenly, fuller first.
fn row_sizes(count: usize) -> Vec<usize> {
    let rows = count.div_ceil(PER_ROW);
    (0..rows)
        .map(|r| count / rows + usize::from(r < count % rows))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::row_sizes;

    #[test]
    fn tiles_fill_rows_of_four_evenly() {
        assert_eq!(row_sizes(0), Vec::<usize>::new());
        assert_eq!(row_sizes(1), [1]);
        assert_eq!(row_sizes(3), [3]);
        assert_eq!(row_sizes(4), [4]);
        assert_eq!(row_sizes(5), [3, 2]);
        assert_eq!(row_sizes(7), [4, 3]);
        assert_eq!(row_sizes(9), [3, 3, 3]);
    }
}
