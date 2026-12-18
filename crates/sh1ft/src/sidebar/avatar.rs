//! An agent's face as the sidebar draws it ([`crate::face`]): the theme's background, a light
//! head, dark eyes and mouth, painted straight into the face's square. Proportions follow the
//! owner's chosen mockup ("little heads"), in fractions of the side; the heads are large and
//! their outlines kept apart (round, square corners, a point up, points on four sides) and
//! tinted by shape, so they still tell apart at 18 px. Every head stays inside the disc the
//! face is drawn in.

use gpui::{
    Bounds, Div, FontWeight, Hsla, ParentElement, PathBuilder, Pixels, Point, Styled, Window,
    canvas, div, fill, point, px, size,
};

use crate::face::{Eyes, Face, Head, Mouth};
use crate::sections::AgentIcon;
use crate::theme::Chrome;

/// Where the eyes sit (down from the top) and how far apart from the middle, then how far the
/// mouth sits under them.
const EYES_Y: f32 = 0.53;
const EYES_GAP: f32 = 0.13;
const MOUTH_DROP: f32 = 0.14;
/// How much of a triangle's or diamond's side a corner's curve takes: small, so the points
/// show.
const ROUND: f32 = 0.1;

/// The provider's pip at the face's corner: its side, and the letter's size.
const PIP: f32 = 11.;
const PIP_TEXT: f32 = 8.;

/// `face` in a square `side` wide, its corners rounded by `radius` (half the side: a disc).
pub(super) fn face(face: Face, side: f32, radius: f32, c: &Chrome) -> Div {
    let head = c.face_heads[face.head as usize];
    let ink = c.face_ink;
    div()
        .flex_none()
        .size(px(side))
        .rounded(px(radius))
        .bg(c.faces[face.bg])
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| paint(face, head, ink, bounds, window),
            )
            .size_full(),
        )
}

/// `face`, with the one letter of its provider on a pip at its bottom right corner.
pub(super) fn face_with_pip(
    look: Face,
    side: f32,
    radius: f32,
    provider: AgentIcon,
    c: &Chrome,
) -> Div {
    div()
        .relative()
        .flex_none()
        .size(px(side))
        .child(face(look, side, radius, c))
        .child(
            div()
                .absolute()
                .right(px(-3.))
                .bottom(px(-3.))
                .size(px(PIP))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(c.card)
                .border_1()
                .border_color(c.hairline)
                .text_size(px(PIP_TEXT))
                .font_weight(FontWeight::BOLD)
                .text_color(c.text)
                .child(pip_letter(provider)),
        )
}

/// The provider's letter: `C` Claude Code, `X` Codex, `V` Vibe, `?` another agent.
pub(super) fn pip_letter(provider: AgentIcon) -> &'static str {
    match provider {
        AgentIcon::Claude => "C",
        AgentIcon::Codex => "X",
        AgentIcon::Vibe => "V",
        AgentIcon::Other | AgentIcon::Shell => "?",
    }
}

fn paint(face: Face, head: Hsla, ink: Hsla, bounds: Bounds<Pixels>, window: &mut Window) {
    let s = f32::from(bounds.size.width);
    let o = bounds.origin;
    // A point at fractions of the side.
    let at = |x: f32, y: f32| point(o.x + px(x * s), o.y + px(y * s));
    match face.head {
        Head::Circle => disc(window, at(0.5, 0.55), 0.34 * s, head),
        Head::Square => {
            let bounds = Bounds::new(at(0.19, 0.22), size(px(0.62 * s), px(0.6 * s)));
            window.paint_quad(fill(bounds, head).corner_radii(px(0.05 * s)));
        }
        Head::Triangle => polygon(window, &[at(0.5, 0.09), at(0.89, 0.8), at(0.11, 0.8)], head),
        Head::Diamond => polygon(
            window,
            &[at(0.5, 0.07), at(0.93, 0.5), at(0.5, 0.93), at(0.07, 0.5)],
            head,
        ),
    }
    // Thin strokes vanish at 20 px: none under one pixel.
    let stroke = (0.06 * s).max(1.2);
    for x in [0.5 - EYES_GAP, 0.5 + EYES_GAP] {
        match face.eyes {
            Eyes::Dots => disc(window, at(x, EYES_Y), (0.05 * s).max(1.1), ink),
            Eyes::Dashes => bar(window, at(x, EYES_Y), 0.11 * s, stroke, ink),
        }
    }
    let mouth = EYES_Y + MOUTH_DROP;
    match face.mouth {
        Mouth::Smile => {
            let mut path = PathBuilder::stroke(px(stroke));
            path.move_to(at(0.41, mouth));
            path.curve_to(at(0.59, mouth), at(0.5, mouth + 0.09));
            if let Ok(path) = path.build() {
                window.paint_path(path, ink);
            }
        }
        Mouth::Flat => bar(window, at(0.5, mouth), 0.14 * s, stroke, ink),
        Mouth::O => disc(window, at(0.5, mouth), (0.045 * s).max(1.1), ink),
    }
}

/// A disc of `radius` around `center`.
fn disc(window: &mut Window, center: Point<Pixels>, radius: f32, color: Hsla) {
    let side = px(2. * radius);
    let bounds = Bounds::new(
        point(center.x - px(radius), center.y - px(radius)),
        size(side, side),
    );
    window.paint_quad(fill(bounds, color).corner_radii(px(radius)));
}

/// A rounded bar `width` long and `thick` high, centred on `center`.
fn bar(window: &mut Window, center: Point<Pixels>, width: f32, thick: f32, color: Hsla) {
    let bounds = Bounds::new(
        point(center.x - px(width / 2.), center.y - px(thick / 2.)),
        size(px(width), px(thick)),
    );
    window.paint_quad(fill(bounds, color).corner_radii(px(thick / 2.)));
}

/// A polygon through `corners`, each corner slightly rounded: the sides stop [`ROUND`] short
/// of it and a curve turns through it.
fn polygon(window: &mut Window, corners: &[Point<Pixels>], color: Hsla) {
    let lerp = |a: Point<Pixels>, b: Point<Pixels>, t: f32| {
        point(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
    };
    let n = corners.len();
    let mut path = PathBuilder::fill();
    for (i, &corner) in corners.iter().enumerate() {
        let (prev, next) = (corners[(i + n - 1) % n], corners[(i + 1) % n]);
        let (from, to) = (lerp(corner, prev, ROUND), lerp(corner, next, ROUND));
        if i == 0 {
            path.move_to(from);
        } else {
            path.line_to(from);
        }
        path.curve_to(to, corner);
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
