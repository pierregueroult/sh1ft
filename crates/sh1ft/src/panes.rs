//! A tab's body: each pane's view at its place in the layout, and the dividers between them.

use gpui::{
    Animation, AnimationExt, AnyElement, BoxShadow, Context, Div, ElementId, FontWeight,
    MouseButton, Stateful, canvas, div, point, prelude::*, px,
};

mod drag;
mod motion;

pub(crate) use drag::{Ghost, PaneDrag, RowDrag, Zone, target as drop_target, uncard};

pub(crate) use motion::{PaneMotion, reduce_motion};

use std::time::Instant;

use sh1ft_browser::Navigation;

use crate::browser::browser_target;
use crate::diff::diff_target;
use crate::diff::review::sanitize;
use crate::layout::{Dir, Rect};
use crate::motion::Arm;
use crate::panebar::bar_text;
use crate::sidebar::icon;
use crate::tab::Tab;
use crate::theme::{self, Chrome};
use crate::window::WorkspaceWindow;

/// A divider being dragged: which split, and where it lies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DividerDrag {
    pub tab: u64,
    pub path: Vec<bool>,
    pub dir: Dir,
    pub split: Rect,
}

impl DividerDrag {
    /// The ratio that puts the boundary under `(x, y)`, in the center's coordinates.
    pub fn ratio_at(&self, x: f32, y: f32) -> f32 {
        match self.dir {
            Dir::Row => (x - self.split.x) / self.split.w,
            Dir::Column => (y - self.split.y) / self.split.h,
        }
    }
}

/// A bar icon's size, and its button's: the bar's 27 px under its divider leave 3 px above and
/// below a button, and a button leaves 4 px around its icon, whole pixels at 1x.
const BAR_ICON: f32 = 13.;
const BAR_BUTTON: f32 = 21.;
/// The card's corner radius less the button's inset, so close sits concentric in the corner.
const BAR_BUTTON_RADIUS: f32 = theme::PANE_RADIUS - BAR_PAD_RIGHT;

/// The bar's spacing: between its parts, and inside its ends.
const BAR_GAP: f32 = 8.;
const BAR_PAD_LEFT: f32 = 8.;
/// The same as the room above and below a button.
const BAR_PAD_RIGHT: f32 = 3.;
/// The room the title and its muted line keep together when cut short.
const TITLE_MIN: f32 = 40.;
/// A glyph of the diff's counts, at the bar's small size, rounded up.
const COUNT_GLYPH: f32 = 7.;
/// What every bar holds: its ends, the title and muted line cut short, minimize, fill and close,
/// and the gaps between them.
const BAR_BASE: f32 = BAR_PAD_LEFT + BAR_PAD_RIGHT + TITLE_MIN + 3. * BAR_BUTTON + 3. * BAR_GAP;
/// The grip and its gap.
const GRIP_ROOM: f32 = BAR_ICON + BAR_GAP;
/// The diff's two file arrows and their gaps.
const ARROWS_ROOM: f32 = 2. * (BAR_BUTTON + BAR_GAP);

/// Which of a bar's optional parts its card has room for. The title always shows, cut short.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BarFit {
    grip: bool,
    counts: bool,
    arrows: bool,
}

impl BarFit {
    /// The width the bar needs with these parts, `counts` the counts' own width.
    fn room(self, counts: Option<f32>) -> f32 {
        let part = |shown: bool, room: f32| if shown { room } else { 0. };
        BAR_BASE
            + part(self.grip, GRIP_ROOM)
            + part(self.arrows, ARROWS_ROOM)
            + part(self.counts, counts.map_or(0., |w| w + BAR_GAP))
    }
}

/// The width of a diff's `+added` and `-removed`, the gap between them included.
fn counts_width(added: u32, removed: u32) -> f32 {
    let glyphs = format!("+{added}-{removed}").chars().count();
    glyphs as f32 * COUNT_GLYPH + BAR_GAP
}

/// What fits a card `width` wide, most useful first: the file arrows (they act), the counts,
/// then the grip.
fn bar_fit(width: f32, counts: Option<f32>, arrows: bool) -> BarFit {
    let mut fit = BarFit::default();
    let take = |fit: &mut BarFit, set: fn(&mut BarFit)| {
        let mut tried = *fit;
        set(&mut tried);
        if tried.room(counts) <= width {
            *fit = tried;
        }
    };
    if arrows {
        take(&mut fit, |f| f.arrows = true);
    }
    if counts.is_some() {
        take(&mut fit, |f| f.counts = true);
    }
    take(&mut fit, |f| f.grip = true);
    fit
}

/// What a bar's buttons show: the pane fills its task, or it is the last one in the tree.
#[derive(Debug, Clone, Copy)]
struct Buttons {
    filled: bool,
    last: bool,
}

impl Buttons {
    /// Filling needs another pane to fold away (`Workspace::toggle_zoom` does nothing on a lone
    /// pane); a filled pane can always give the room back.
    fn fill_acts(self) -> bool {
        self.filled || !self.last
    }

    /// The last pane in the tree stays there.
    fn minimize_acts(self) -> bool {
        !self.last
    }
}

/// A pane's card inside its layout rect: half a gap in on each side.
pub(crate) fn card(r: Rect) -> Rect {
    let half = theme::GAP / 2.;
    Rect {
        x: r.x + half,
        y: r.y + half,
        w: (r.w - theme::GAP).max(0.),
        h: (r.h - theme::GAP).max(0.),
    }
}

/// Where a card's terminal lies: the card under its bar.
pub(crate) fn terminal_rect(card: Rect) -> Rect {
    let bar = theme::PANE_BAR.min(card.h);
    Rect {
        y: card.y + bar,
        h: card.h - bar,
        ..card
    }
}

/// Where a card is drawn while it moves, and the size its terminal is laid out at: the
/// destination's, from the first frame, so the program is resized once per motion and the moving
/// card clips it (or shows its own background past it).
pub(crate) fn frames(drawn: Rect, last: Rect) -> (Rect, (f32, f32)) {
    let term = terminal_rect(card(last));
    (card(drawn), (term.w, term.h))
}

/// The layout rects of `tab` inside `area`: its focused pane alone when it is filled.
pub(crate) fn tab_rects(tab: &Tab, area: Rect) -> Vec<(String, Rect)> {
    if tab.zoomed {
        vec![(tab.focused.clone(), area)]
    } else {
        tab.layout.rects(area)
    }
}

/// What the panes are drawn from this frame: the area they are drawn in (narrower or wider while
/// the sidebar slides), the area the layout settles in, the motion armed by the change that
/// led here, and the time.
pub(crate) struct Frame<'a> {
    pub drawn: Rect,
    pub last: Rect,
    pub arm: Option<Arm>,
    pub now: Instant,
    pub motion: &'a mut PaneMotion,
}

pub(crate) fn body(
    w: &WorkspaceWindow,
    tab: &Tab,
    frame: Frame,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> AnyElement {
    let Frame {
        drawn: area,
        last,
        arm,
        now: instant,
        motion,
    } = frame;
    let arm = motion.begin(tab.id, arm);
    let rects = tab_rects(tab, area);
    let chips = w.workspace().shelf_chips();
    let origin = motion.panes_origin.get();
    // A pane gone from the layout with none new: the others close the gap, a little faster.
    let closed = rects.iter().all(|(a, _)| motion.cards.get(a).is_some())
        && rects.len() < motion.cards.len();
    let arm = match arm {
        Some(Arm::PANES) if closed => Some(Arm::CLOSE),
        arm => arm,
    };
    // A card that left for the shelf flies to its chip, from where it was drawn.
    let shown = |key: &str| rects.iter().any(|(address, _)| address == key);
    if let Some(arm) = arm {
        let gone: Vec<String> = motion
            .cards
            .keys()
            .filter(|key| !shown(key) && chips.iter().any(|chip| chip == key))
            .map(str::to_owned)
            .collect();
        for key in gone {
            let from = card(motion.cards.get(&key).map_or(area, |t| t.at(instant)));
            let to = motion.chip_rect(&key, origin).unwrap_or(Rect {
                x: area.x + area.w,
                y: area.y - theme::TOP_BAR,
                w: 0.,
                h: 0.,
            });
            motion.flights.enter(&key, from, to, instant, arm);
        }
    }
    motion.flights.retain(|key| !shown(key));
    motion.flights.retain_running(instant);
    // A chip is measured only once drawn, a frame after its card took off: the flight follows it
    // there, keeping its pace.
    let flying: Vec<String> = motion.flights.keys().map(str::to_owned).collect();
    for key in flying {
        if let Some(chip) = motion.chip_rect(&key, origin) {
            motion.flights.drive(&key, chip, instant, None);
        }
    }
    motion.settle(instant);
    // A card coming in grows from the pane it split, or comes down from its chip.
    if let Some(arm) = arm {
        for (address, target) in &rects {
            if motion.cards.get(address).is_some() {
                continue;
            }
            let from = if motion.chips_seen.contains(address) {
                motion.chip_rect(address, origin).unwrap_or(*target)
            } else {
                let sibling = tab.layout.sibling(address);
                motion::grow_from(*target, sibling.map(|(_, dir, second)| (dir, second)))
            };
            motion.cards.enter(address, from, *target, instant, arm);
            motion.entered.insert(address.clone());
        }
    }
    motion.chips_seen = chips;
    let lasts: std::collections::HashMap<String, Rect> = tab_rects(tab, last).into_iter().collect();
    motion.cards.retain(shown);
    motion.entered.retain(|key| shown(key));
    // With more than one card on screen, the focused one wears the accent ring; the others, and
    // a card alone, a shadow.
    let split = rects.len() > 1;
    let last = tab.visible().len() <= 1;
    let now = crate::workspace::now_ms();
    let mut ring = None;
    let (dragged, drop) = w.pane_drag();
    // A pane is dragged by its bar only where it has somewhere to go.
    let draggable = !tab.zoomed && tab.visible().len() > 1;
    // The focused card is drawn last: the pane being moved passes over the ones making room.
    let mut rects = rects;
    rects.sort_by_key(|(address, _)| *address == tab.focused);
    let panes: Vec<_> = rects
        .into_iter()
        .map(|(address, target)| {
            let at = motion.cards.drive(&address, target, instant, arm);
            let to = lasts.get(&address).copied().unwrap_or(target);
            let opacity = motion.opacity(&address, instant);
            (address, frames(at, to), opacity)
        })
        .collect();
    // The flights, over the cards that stay: the card growing into the room left never hides
    // the one on its way to the shelf.
    let flights: Vec<_> = motion
        .flights
        .keys()
        .filter_map(|key| {
            let flight = motion.flights.get(key)?;
            let term = terminal_rect(flight.from());
            let opacity = motion.opacity(key, instant);
            Some(flying_card(
                w,
                key,
                flight.at(instant),
                (term.w, term.h),
                opacity,
                c,
            ))
        })
        .collect();
    let panes = panes
        .into_iter()
        .map(|(address, (r, (term_w, term_h)), opacity)| {
            let focused = split && address == tab.focused;
            if focused {
                // The ring rides on its card: it never moves on its own.
                ring = Some(focus_ring(r, c));
            }
            let title: gpui::SharedString = bar_text(w.workspace(), &address, now).title.into();
            let drag = PaneDrag {
                leaf: address.clone(),
                tab: tab.id,
            };
            let bar = bar(
                w,
                &address,
                r.w,
                Buttons {
                    filled: tab.zoomed,
                    last,
                },
                now,
                c,
                cx,
            )
            .id(ElementId::Name(format!("bar:{address}").into()))
            .when(draggable, |bar| {
                let c = *c;
                bar.cursor_grab().on_drag(drag, move |_, at, _, cx| {
                    cx.new(|_| drag::Ghost {
                        icon: "icons/terminal-window.svg",
                        title: title.clone(),
                        at,
                        c,
                    })
                })
            });
            // The dragged card stays dimmed in its place until the drop.
            let opacity = if dragged == Some(address.as_str()) {
                opacity * DRAGGED_OPACITY
            } else {
                opacity
            };
            // At its destination's size: the card clips it while it moves.
            let content = div()
                .debug_selector(|| format!("pane-body:{address}"))
                .flex_none()
                .w(px(term_w))
                .h(px(term_h))
                .children(w.leaf_view(&address));
            div()
                // Named by its pane: its buttons' ids stay its own when the layout changes.
                .id(ElementId::Name(address.clone().into()))
                .debug_selector(|| "pane-card".into())
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px(r.h))
                .flex()
                .flex_col()
                .rounded(px(theme::PANE_RADIUS))
                .when(!focused, |card| {
                    card.shadow(vec![BoxShadow {
                        color: c.shadow,
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(1.),
                        spread_radius: px(0.),
                    }])
                })
                .overflow_hidden()
                .opacity(opacity)
                // A click in a pane gives it the focus.
                .on_any_mouse_down(cx.listener(move |w, _, window, cx| {
                    if w.workspace().focused_leaf() != Some(address.as_str()) {
                        w.select_address(&address, window, cx);
                    }
                }))
                .child(bar)
                .child(content)
        });
    let panes: Vec<_> = panes.collect();
    // Where the dragged pane would go: the target's card, or its half on that side.
    let preview = drop.and_then(|(target, zone)| {
        let r = lasts.get(target)?;
        Some(drag::preview(card(*r), *zone))
    });
    let preview = match preview {
        Some(p) => {
            let arm = (!reduce_motion()).then_some(Arm::PREVIEW);
            Some(drop_preview(
                motion.preview.drive("preview", p, instant, arm),
                c,
            ))
        }
        None => {
            motion.preview.clear();
            None
        }
    };
    let dividers = if tab.zoomed {
        Vec::new()
    } else {
        tab.layout.dividers(area)
    };
    let dividers = dividers.into_iter().enumerate().map(|(i, d)| {
        // The grip is the gap between the cards.
        let grip = theme::GAP;
        let (x, y, width, height) = match d.dir {
            Dir::Row => (d.at - grip / 2., d.split.y, grip, d.split.h),
            Dir::Column => (d.split.x, d.at - grip / 2., d.split.w, grip),
        };
        let drag = DividerDrag {
            tab: tab.id,
            path: d.path,
            dir: d.dir,
            split: d.split,
        };
        div()
            .id(("divider", i))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .map(|grip| match d.dir {
                Dir::Row => grip.cursor_col_resize(),
                Dir::Column => grip.cursor_row_resize(),
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |w, _, _, cx| {
                    w.start_drag(drag.clone());
                    cx.stop_propagation();
                }),
            )
    });
    let measure = motion.panes_origin.clone();
    let fade = motion.fade;
    div()
        .id("panes")
        .relative()
        .flex_1()
        .min_h_0()
        // Where the panes area lies in the window: chips are measured in window coordinates.
        .child(
            canvas(
                move |bounds, _, _| measure.set((bounds.origin.x.into(), bounds.origin.y.into())),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .children(panes)
        .children(preview)
        // Over the cards, so a neighbor's shadow stays under it; under the dividers, which keep
        // their grip on the gap.
        .children(ring)
        .children(flights)
        .children(dividers)
        .on_drag_move::<PaneDrag>(cx.listener(|w, e: &gpui::DragMoveEvent<PaneDrag>, _, cx| {
            let drag = e.drag(cx).clone();
            let at = e.event.position;
            let inside = e.bounds.contains(&at);
            let local = (
                f32::from(at.x - e.bounds.origin.x),
                f32::from(at.y - e.bounds.origin.y),
            );
            w.drag_pane_over(&drag, inside.then_some(local), cx);
        }))
        .on_drop::<PaneDrag>(
            cx.listener(|w, drag: &PaneDrag, window, cx| w.drop_pane(drag, window, cx)),
        )
        .on_drag_move::<RowDrag>(cx.listener(|w, e: &gpui::DragMoveEvent<RowDrag>, _, cx| {
            let at = e.event.position;
            let local = (
                f32::from(at.x - e.bounds.origin.x),
                f32::from(at.y - e.bounds.origin.y),
            );
            w.drag_row_over(e.bounds.contains(&at).then_some(local), cx);
        }))
        .on_drop::<RowDrag>(
            cx.listener(|w, drag: &RowDrag, window, cx| w.drop_dragged_row(drag, window, cx)),
        )
        // Any change under Reduce motion fades in instead of moving.
        .with_animation(
            ElementId::NamedInteger("panes-in".into(), fade),
            Animation::new(Arm::FADE.dur).with_easing(gpui::ease_out_quint()),
            |panes, t| panes.opacity(t),
        )
        .into_any_element()
}

/// A card on its way to the shelf: its bar's title and its terminal, clipped by the shrinking
/// card and fading out. Nothing in it answers the pointer.
fn flying_card(
    w: &WorkspaceWindow,
    leaf: &str,
    r: Rect,
    (term_w, term_h): (f32, f32),
    opacity: f32,
    c: &Chrome,
) -> Div {
    let title = bar_text(w.workspace(), leaf, crate::workspace::now_ms()).title;
    div()
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
        .flex()
        .flex_col()
        .rounded(px(theme::PANE_RADIUS))
        .bg(c.card)
        .overflow_hidden()
        .opacity(opacity)
        .child(
            div()
                .flex_none()
                .h(px(theme::PANE_BAR))
                .px(px(10.))
                .flex()
                .items_center()
                .text_size(px(theme::TEXT_SM))
                .text_color(c.text)
                .whitespace_nowrap()
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .w(px(term_w))
                .h(px(term_h))
                .children(w.leaf_view(leaf)),
        )
}

/// A pane's bar: grip, title, muted line, then the diff's file arrows, minimize, fill, close.
/// A card too narrow for all of it drops the grip, then the counts, then the arrows
/// ([`bar_fit`]).
fn bar(
    w: &WorkspaceWindow,
    leaf: &str,
    width: f32,
    buttons: Buttons,
    now: u64,
    c: &Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Div {
    let mut text = bar_text(w.workspace(), leaf, now);
    let diff = diff_target(leaf).and_then(|t| w.diff_view(t));
    let browser = browser_target(leaf).filter(|t| w.browser_view(t).is_some());
    let mut counts = None;
    if let Some(view) = diff {
        let view = view.read(cx);
        text.sub = view.bar_sub();
        counts = view.bar_counts();
    }
    let mut editing = false;
    if let Some(view) = browser.and_then(|t| w.browser_view(t)) {
        let view = view.read(cx);
        if !view.title().is_empty() {
            text.title = sanitize(view.title());
        }
        let (address, typing) = view.address();
        editing = typing;
        // The field's caret while the owner types an address.
        text.sub = if typing {
            format!("{}\u{258f}", sanitize(address))
        } else {
            sanitize(address)
        };
    }
    let fit = bar_fit(
        width,
        counts.map(|(added, removed)| counts_width(added, removed)),
        diff.is_some() || browser.is_some(),
    );
    // A diff's lines added and removed, in their own colors after the muted line.
    let counts = counts.filter(|_| fit.counts).map(|(added, removed)| {
        div()
            .flex_none()
            .flex()
            .gap(px(BAR_GAP))
            .text_size(px(theme::TEXT_XS))
            .child(
                div()
                    .text_color(c.count(added, c.added()))
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .text_color(c.count(removed, c.removed()))
                    .child(format!("-{removed}")),
            )
    });
    let arrows = (diff.is_some() && fit.arrows).then(|| {
        [("‹", false), ("›", true)].map(|(glyph, forward)| {
            let leaf = leaf.to_owned();
            bar_button(
                ("file", usize::from(forward)),
                div().text_size(px(theme::TEXT_BODY)).child(glyph),
                c,
            )
            .on_click(cx.listener(move |w, _, _, cx| w.step_diff_file(&leaf, forward, cx)))
        })
    });
    let fill_icon = if buttons.filled {
        "icons/corners-in.svg"
    } else {
        "icons/corners-out.svg"
    };
    let controls = bar_button_ids().map(|id| {
        let leaf = leaf.to_owned();
        match id {
            // Filled, the button stays lit: it gives the room back.
            "fill" if buttons.fill_acts() => bar_button(id, icon(fill_icon, BAR_ICON, c.muted), c)
                .when(buttons.filled, |b| b.bg(c.raised))
                .on_click(cx.listener(move |w, _, window, cx| w.fill_leaf(&leaf, window, cx))),
            "fill" => inert_button(id, fill_icon, c),
            "minimize" if buttons.minimize_acts() => {
                bar_button(id, icon("icons/minus.svg", BAR_ICON, c.muted), c).on_click(
                    cx.listener(move |w, _, window, cx| w.minimize_leaf(&leaf, window, cx)),
                )
            }
            "minimize" => inert_button(id, "icons/minus.svg", c),
            _ => bar_button(id, icon("icons/x.svg", BAR_ICON, c.muted), c)
                .on_click(cx.listener(move |w, _, window, cx| w.close_from_bar(&leaf, window, cx))),
        }
    });
    // Back and forward with the arrows' room, reload when there is room for one more.
    let reload_fits = fit.room(None) + BAR_BUTTON + BAR_GAP <= width;
    let page_buttons =
        browser.filter(|_| fit.arrows).map(|task| {
            let buttons = [
                ("back", "icons/arrow-left.svg", Navigation::Back),
                ("forward", "icons/arrow-right.svg", Navigation::Forward),
                ("reload", "icons/arrow-clockwise.svg", Navigation::Reload),
            ];
            let shown = if reload_fits { 3 } else { 2 };
            buttons
                .into_iter()
                .take(shown)
                .map(|(id, path, navigation)| {
                    let task = task.to_owned();
                    bar_button(id, icon(path, BAR_ICON, c.muted), c).on_click(cx.listener(
                        move |w, _, _, cx| w.navigate_browser(&task, navigation.clone(), cx),
                    ))
                })
                .collect::<Vec<_>>()
        });
    let title = title_block(text.title, text.sub, c);
    // A click on a browser's title or address opens its address field.
    let title = match browser {
        Some(task) => {
            let task = task.to_owned();
            title
                .id("address")
                .debug_selector(|| "browser-address".into())
                .when(editing, |t| t.text_color(c.text))
                .cursor_text()
                .on_click(cx.listener(move |w, _, window, cx| {
                    w.edit_browser_address(&task, window, cx);
                }))
                .into_any_element()
        }
        None => title.into_any_element(),
    };
    bar_frame(c)
        .when(fit.grip, |bar| {
            bar.child(icon("icons/dots-six-vertical.svg", BAR_ICON, c.muted))
        })
        .child(title)
        .children(counts)
        .children(arrows.into_iter().flatten())
        .children(page_buttons.into_iter().flatten())
        .children(controls)
}

/// How opaque a dragged card stays in its place.
const DRAGGED_OPACITY: f32 = 0.4;

/// Where a dragged pane would land: the accent, faint inside and ringed.
fn drop_preview(r: Rect, c: &Chrome) -> Div {
    let mut fill = c.accent;
    fill.a *= 0.15;
    div()
        .debug_selector(|| "drop-preview".into())
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
        .rounded(px(theme::PANE_RADIUS))
        .bg(fill)
        .border(px(1.5))
        .border_color(c.accent)
}

/// The bar's own box: 28 px high, the card's color, its top corners rounded as the card's. GPUI
/// clips a card's children to its rectangle, not to its rounded corners: a square bar would
/// paint past the card's arc.
fn bar_frame(c: &Chrome) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .h(px(theme::PANE_BAR))
        // A card under `BAR_BASE` clips its bar rather than spill over its edge.
        .overflow_hidden()
        .gap(px(BAR_GAP))
        .pl(px(BAR_PAD_LEFT))
        .pr(px(BAR_PAD_RIGHT))
        .rounded_t(px(theme::PANE_RADIUS))
        .bg(c.card)
        .border_b_1()
        .border_color(c.divider)
        .text_size(px(theme::TEXT_SM))
}

/// The focused card's accent ring: outside the card, a sibling of it in the panes' layer, so the
/// card's bar and body keep their place and padding with or without the focus. Its box is the
/// card grown by the ring on every side and its radius the card's plus the ring, so its inner
/// edge follows the card's arcs. It takes no mouse events: a click goes to the card or the
/// divider under it.
fn focus_ring(card: Rect, c: &Chrome) -> Div {
    div()
        .debug_selector(|| "focus-ring".into())
        .absolute()
        .left(px(card.x - theme::FOCUS_RING))
        .top(px(card.y - theme::FOCUS_RING))
        .w(px(card.w + 2. * theme::FOCUS_RING))
        .h(px(card.h + 2. * theme::FOCUS_RING))
        .rounded(px(theme::PANE_RADIUS + theme::FOCUS_RING))
        .map(|mut ring| {
            let edges = &mut ring.style().border_widths;
            for side in [
                &mut edges.top,
                &mut edges.right,
                &mut edges.bottom,
                &mut edges.left,
            ] {
                *side = Some(px(theme::FOCUS_RING).into());
            }
            ring
        })
        .border_color(c.accent)
}

/// The bar's buttons, in drawn order.
fn bar_button_ids() -> [&'static str; 3] {
    ["minimize", "fill", "close"]
}

/// The title, then the muted line right after it. Together they never go under `TITLE_MIN`; inside,
/// the muted line, flex from nothing, empties first and the title gives way last.
fn title_block(title: String, sub: String, c: &Chrome) -> Div {
    div()
        .flex_1()
        .min_w(px(TITLE_MIN))
        .overflow_hidden()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(BAR_GAP))
        .child(
            div()
                .debug_selector(|| "pane-title".into())
                .flex_shrink()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child(title),
        )
        .child(
            div()
                .debug_selector(|| "pane-sub".into())
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.muted)
                .child(sub),
        )
}

/// A bar button that cannot act here: its icon dimmed, no pointer, no handler.
fn inert_button(id: &'static str, name: &'static str, c: &Chrome) -> Stateful<Div> {
    let mut dim = c.muted;
    dim.a *= 0.4;
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(BAR_BUTTON))
        .child(icon(name, BAR_ICON, dim))
}

/// A square button of the bar, lit under the pointer.
fn bar_button(id: impl Into<ElementId>, content: impl IntoElement, c: &Chrome) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(BAR_BUTTON))
        .rounded(px(BAR_BUTTON_RADIUS))
        .text_color(c.muted)
        .hover(|b| b.bg(c.hover))
        .cursor_pointer()
        // The card's own mouse down would focus first: the button acts on its pane by name.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(content)
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, Pixels, Render, TestAppContext, Window};

    use super::*;

    #[test]
    fn the_terminal_size_comes_from_the_destination() {
        let last = Rect {
            x: 0.,
            y: 0.,
            w: 400.,
            h: 300.,
        };
        let drawn = Rect { w: 50., ..last };
        let (card_at, size) = frames(drawn, last);
        let term = terminal_rect(card(last));
        assert_eq!(size, (term.w, term.h));
        assert_eq!(card_at, card(drawn));
    }

    #[test]
    fn a_settled_pane_draws_where_it_lies() {
        let r = Rect {
            x: 10.,
            y: 20.,
            w: 300.,
            h: 200.,
        };
        assert_eq!(frames(r, r).0, card(r));
    }

    #[test]
    fn bar_buttons_read_minimize_fill_close() {
        assert_eq!(bar_button_ids(), ["minimize", "fill", "close"]);
    }

    /// A card 400 px wide: the title block between the grip and the three buttons.
    struct TitleProbe(&'static str);

    impl Render for TitleProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let c = theme::current(cx);
            div()
                .w(px(400.))
                .h(px(theme::PANE_BAR))
                .text_size(px(theme::TEXT_SM))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(BAR_GAP))
                .child(title_block(self.0.into(), "marnegrise-site".into(), &c))
                .child(div().flex_none().w(px(3. * BAR_BUTTON + 2. * BAR_GAP)))
        }
    }

    /// The title's box, its text's width as drawn, and the subtitle's box.
    fn title_and_sub(
        title: &'static str,
        cx: &mut TestAppContext,
    ) -> (Bounds<Pixels>, Pixels, Bounds<Pixels>) {
        let (_, cx) = cx.add_window_view(|_, _| TitleProbe(title));
        cx.run_until_parked();
        let title_box = cx.debug_bounds("pane-title").expect("a title");
        let sub = cx.debug_bounds("pane-sub").expect("a subtitle");
        let text = cx.update(|window, _| {
            // Shaped as `title_block` draws it: semibold.
            let mut run = window.text_style().to_run(title.len());
            run.font.weight = FontWeight::SEMIBOLD;
            window
                .text_system()
                .shape_line(title.into(), px(theme::TEXT_SM), &[run], None)
                .width
        });
        (title_box, text, sub)
    }

    #[gpui::test]
    fn a_short_title_keeps_its_subtitle_beside_it(cx: &mut TestAppContext) {
        let (title, text, sub) = title_and_sub("zsh", cx);
        // The title's box hugs its text (layout rounds to the pixel)...
        assert!(
            title.size.width >= text && title.size.width - text < px(1.),
            "title box {title:?}, text {text:?}"
        );
        // ...and the subtitle starts one gap after it.
        assert_eq!(sub.left() - title.right(), px(BAR_GAP), "{title:?} {sub:?}");
        assert!(sub.size.width > px(0.), "the subtitle shows");
    }

    /// The corners a box asks for: top left, top right, bottom right, bottom left.
    fn corners(mut d: Div) -> [Option<gpui::AbsoluteLength>; 4] {
        let r = &d.style().corner_radii;
        [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
    }

    #[test]
    fn the_bar_rounds_its_top_as_the_card_and_the_ring_around_it() {
        let c = theme::chrome(&sh1ft_term::Appearance::default(), &Default::default());
        let radius = Some(gpui::AbsoluteLength::Pixels(px(theme::PANE_RADIUS)));
        assert_eq!(corners(bar_frame(&c)), [radius, radius, None, None]);
        let card = Rect {
            x: 4.,
            y: 4.,
            w: 200.,
            h: 100.,
        };
        let outer = Some(gpui::AbsoluteLength::Pixels(px(
            theme::PANE_RADIUS + theme::FOCUS_RING
        )));
        assert_eq!(corners(focus_ring(card, &c)), [outer; 4]);
    }

    #[test]
    fn a_lone_pane_can_neither_fill_nor_minimize() {
        let lone = Buttons {
            filled: false,
            last: true,
        };
        assert!(!lone.fill_acts() && !lone.minimize_acts());
        let split = Buttons {
            filled: false,
            last: false,
        };
        assert!(split.fill_acts() && split.minimize_acts());
    }

    /// 8 + 3 padding, the 40 px title floor, three 21 px buttons and three 8 px gaps; the grip is
    /// a 13 px icon and a gap; the arrows, two buttons and their gaps.
    #[test]
    fn the_bar_widths_follow_its_measurements() {
        assert_eq!(BAR_BASE, 138.);
        assert_eq!(GRIP_ROOM, 21.);
        assert_eq!(ARROWS_ROOM, 58.);
        assert_eq!(BAR_BUTTON_RADIUS, 7.);
    }

    #[test]
    fn a_shell_bar_drops_its_grip_when_narrow() {
        let wide = bar_fit(300., None, false);
        assert_eq!(
            wide,
            BarFit {
                grip: true,
                counts: false,
                arrows: false,
            }
        );
        assert!(bar_fit(BAR_BASE + GRIP_ROOM, None, false).grip);
        assert!(!bar_fit(BAR_BASE + GRIP_ROOM - 1., None, false).grip);
        assert_eq!(bar_fit(80., None, false), BarFit::default());
    }

    #[test]
    fn a_diff_bar_keeps_its_arrows_then_its_counts_then_its_grip() {
        let width = counts_width(12, 3);
        let counts = Some(width);
        let all = BarFit {
            grip: true,
            counts: true,
            arrows: true,
        };
        assert_eq!(bar_fit(500., counts, true), all);
        let arrows_only = BAR_BASE + ARROWS_ROOM;
        assert_eq!(
            bar_fit(arrows_only, counts, true),
            BarFit {
                arrows: true,
                ..BarFit::default()
            }
        );
        let with_counts = arrows_only + width + BAR_GAP;
        assert_eq!(
            bar_fit(with_counts, counts, true),
            BarFit { grip: false, ..all }
        );
        assert_eq!(bar_fit(with_counts + GRIP_ROOM, counts, true), all);
        assert_eq!(
            bar_fit(arrows_only - 1., counts, true),
            BarFit {
                counts: true,
                ..BarFit::default()
            },
            "no room for the arrows: the counts still fit"
        );
        assert_eq!(bar_fit(BAR_BASE, counts, true), BarFit::default());
    }

    /// From `BAR_BASE` up, what the bar holds fits its card. Below, it holds only what every bar
    /// does (title at `TITLE_MIN`, fill, minimize, close), and the bar clips it.
    #[test]
    fn a_bar_never_asks_more_than_its_card() {
        let counts = Some(counts_width(1234, 56));
        for width in (0..700).map(|w| w as f32) {
            for (counts, arrows) in [(None, false), (counts, true), (None, true)] {
                let fit = bar_fit(width, counts, arrows);
                if width < BAR_BASE {
                    assert_eq!(fit, BarFit::default(), "{width}: only the fixed parts");
                    assert_eq!(fit.room(counts), BAR_BASE, "{width}");
                } else {
                    assert!(
                        fit.room(counts) <= width,
                        "{width}: {fit:?} needs {}",
                        fit.room(counts)
                    );
                }
            }
        }
    }

    #[test]
    fn the_terminal_lies_under_the_bar() {
        let card = Rect {
            x: 4.,
            y: 4.,
            w: 400.,
            h: 300.,
        };
        assert_eq!(
            terminal_rect(card),
            Rect {
                x: 4.,
                y: 4. + theme::PANE_BAR,
                w: 400.,
                h: 300. - theme::PANE_BAR,
            }
        );
        let tiny = Rect { h: 10., ..card };
        assert_eq!(terminal_rect(tiny).h, 0.);
    }
}
