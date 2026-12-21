//! Draws the overlay over a browser pane's frame: the intent pill at the top center, the
//! viewport chip at the bottom left, the take control pill at the bottom right; and the history
//! strip under the frame. GPUI elements over the painted image: nothing reaches the page, its
//! DOM or the agent's screenshots.

use gpui::{
    AnyElement, AppContext, Bounds, Context, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px, relative,
};

use super::overlay::{Chip, ChipState, ControlPill, Overlay};
use super::view::BrowserView;
use crate::sidebar::avatar;
use crate::theme::{self, Chrome, KbdSize};
use crate::topbar::Tooltip;

/// The space between the frame's edges and what sits on it.
const INSET: f32 = 10.;
/// A pill's height, and the face beside the intent.
const PILL: f32 = 26.;
const FACE: f32 = 16.;
/// The history strip under the frame.
pub(crate) const STRIP: f32 = 36.;
const CHIP: f32 = 22.;
/// A running chip's live dot.
const DOT: f32 = 6.;

/// The pills and chips over the frame drawn at `frame` (in the pane's coordinates). `caps` are
/// the keys of the take control action.
pub(crate) fn frame_overlay(
    overlay: &Overlay,
    frame: Bounds<Pixels>,
    caps: Option<&[String]>,
    mono: Option<SharedString>,
    c: &Chrome,
    cx: &mut Context<BrowserView>,
) -> impl IntoElement + use<> {
    div()
        .absolute()
        .left(frame.origin.x)
        .top(frame.origin.y)
        .w(frame.size.width)
        .h(frame.size.height)
        .children(
            overlay
                .intent_pill
                .as_ref()
                .map(|(intent, words)| intent_pill(overlay, intent, words, mono.clone(), c)),
        )
        .child(
            div()
                .absolute()
                .left(px(INSET))
                .bottom(px(INSET))
                .flex()
                .items_center()
                .h(px(CHIP))
                .px(px(8.))
                .rounded(px(theme::CHIP_RADIUS))
                .bg(c.raised)
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .when_some(mono.clone(), |d, family| d.font_family(family))
                .child(overlay.viewport_chip.clone()),
        )
        .children(
            overlay
                .control_pill
                .map(|pill| control_pill(pill, caps, c, cx)),
        )
}

/// What the agent is trying to do, in its own words, and the gesture beside it in monospace,
/// with the agent's face; one line, cut.
fn intent_pill(
    overlay: &Overlay,
    intent: &Option<String>,
    words: &str,
    mono: Option<SharedString>,
    c: &Chrome,
) -> impl IntoElement + use<> {
    div()
        .absolute()
        .top(px(INSET))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .debug_selector(|| "browser-intent".into())
                .flex()
                .flex_row()
                .items_center()
                .max_w(relative(0.8))
                .h(px(PILL))
                .gap(px(8.))
                .px(px(10.))
                .rounded_full()
                .bg(c.raised)
                .border_1()
                .border_color(c.hairline)
                .shadow_md()
                .text_size(px(theme::TEXT_SM))
                .children(
                    overlay
                        .agent_face
                        .map(|face| avatar::face(face, FACE, FACE / 2., c)),
                )
                .children(
                    intent
                        .clone()
                        .map(|intent| div().min_w_0().truncate().text_color(c.text).child(intent)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(c.muted)
                        .when_some(mono, |d, family| d.font_family(family))
                        .child(words.to_owned()),
                ),
        )
}

/// "Prendre la main" on the accent while an agent drives, "Rendre la main" in the text color
/// while the owner holds the page; a click, or the action's key, swaps them.
fn control_pill(
    pill: ControlPill,
    caps: Option<&[String]>,
    c: &Chrome,
    cx: &mut Context<BrowserView>,
) -> AnyElement {
    let (label, bg, ink) = match pill {
        ControlPill::Take => ("Prendre la main", c.accent, theme::on_accent(c)),
        ControlPill::Give => ("Rendre la main", c.text, c.card),
    };
    div()
        .id("browser-control")
        .debug_selector(|| "browser-control".into())
        .absolute()
        .right(px(INSET))
        .bottom(px(INSET))
        .flex()
        .flex_row()
        .items_center()
        .h(px(PILL))
        .gap(px(8.))
        .px(px(12.))
        .rounded_full()
        .bg(bg)
        .shadow_md()
        .text_size(px(theme::TEXT_SM))
        .text_color(ink)
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        // The pill's clicks are the owner's, never the page's.
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _, _, cx| {
                cx.stop_propagation();
                view.toggle_control(cx);
            }),
        )
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(label)
        .children(caps.map(|caps| match pill {
            ControlPill::Take => theme::kbd_on_accent(caps, c),
            ControlPill::Give => caps_on_text(caps, c),
        }))
        .into_any_element()
}

/// Key caps on the "Rendre la main" pill, its fill the text color.
fn caps_on_text(caps: &[String], c: &Chrome) -> gpui::Div {
    let mut on = *c;
    on.chip = c.text;
    on.hairline = c.card;
    on.muted = c.card;
    theme::kbd(caps, KbdSize::Small, &on)
}

/// The gestures as chips, oldest on the left, the newest always in view; a failed one tells
/// its reason on hover.
pub(crate) fn history_strip(
    chips: &[Chip],
    mono: Option<SharedString>,
    c: &Chrome,
) -> impl IntoElement + use<> {
    let last = chips.len().saturating_sub(1);
    let items = chips.iter().enumerate().flat_map(|(i, chip)| {
        let separator = (i > 0).then(|| {
            div()
                .flex_none()
                .text_color(c.faint)
                .child("›")
                .into_any_element()
        });
        separator
            .into_iter()
            .chain(std::iter::once(chip_element(i, chip, i == last, c)))
    });
    div()
        .debug_selector(|| "browser-history".into())
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .overflow_hidden()
        .h(px(STRIP))
        .gap(px(6.))
        .px(px(INSET))
        .border_t_1()
        .border_color(c.hairline)
        .bg(c.card)
        .text_size(px(theme::TEXT_XS))
        .when_some(mono, |d, family| d.font_family(family))
        .children(items.collect::<Vec<_>>())
}

/// One chip: `✓ open /login`, `✕ goto /x`, or the running one in the agent's color with a dot.
fn chip_element(at: usize, chip: &Chip, newest: bool, c: &Chrome) -> AnyElement {
    let agent = chip.face.map_or(c.text, |face| c.faces[face.bg]);
    let (mark, mark_color, text_color) = match &chip.state {
        ChipState::Running => (None, agent, agent),
        ChipState::Done => (Some("✓"), c.success, c.text),
        ChipState::Failed(_) => (Some("✕"), c.danger, c.danger),
    };
    let reason = match &chip.state {
        ChipState::Failed(reason) => Some(SharedString::from(reason.clone())),
        _ => None,
    };
    div()
        .id(("browser-chip", at))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(CHIP))
        .gap(px(4.))
        .px(px(6.))
        .rounded(px(theme::CHIP_RADIUS))
        .when(newest, |d| d.bg(c.chip))
        .text_color(text_color)
        .map(|d| match mark {
            Some(mark) => d.child(div().text_color(mark_color).child(mark)),
            None => d.child(div().size(px(DOT)).rounded_full().bg(mark_color)),
        })
        .child(chip.label())
        .when_some(reason, |d, reason| {
            d.tooltip(move |_, cx| cx.new(|_| Tooltip::new(reason.clone(), None)).into())
        })
        .into_any_element()
}
