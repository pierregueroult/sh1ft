//! A tab's panes: a binary tree of splits, each leaf one core terminal by its address.

use serde::{Deserialize, Serialize};

/// How a split lays its two children: side by side, or one above the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Row,
    Column,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Leaf(String),
    /// `ratio` is `a`'s share of the split's extent along `dir`.
    Split {
        dir: Dir,
        ratio: f32,
        a: Box<Layout>,
        b: Box<Layout>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Down,
    Up,
    Right,
}

impl Direction {
    /// The split a pane placed on this side makes: side by side, or stacked.
    pub fn axis(self) -> Dir {
        match self {
            Direction::Left | Direction::Right => Dir::Row,
            Direction::Up | Direction::Down => Dir::Column,
        }
    }

    /// Right and down grow the ratio, and put a placed pane second.
    pub fn forward(self) -> bool {
        matches!(self, Direction::Right | Direction::Down)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveResult {
    /// The pane to focus if the removed one had it: the first pane of its sibling.
    Removed {
        sibling_focus: String,
    },
    /// The tree was that one pane: the tab goes.
    Empty,
    Absent,
}

/// A boundary between a split's two children.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// The split's turns from the root (see `set_ratio`).
    pub path: Vec<bool>,
    pub dir: Dir,
    /// The split's whole rectangle.
    pub split: Rect,
    /// The boundary's position: x for a row, y for a column.
    pub at: f32,
}

/// Ratios stay off the edges so a pane never collapses to nothing.
const RATIO_MIN: f32 = 0.02;

impl Rect {
    fn cut(self, dir: Dir, ratio: f32) -> (Rect, Rect) {
        match dir {
            Dir::Row => {
                let w = self.w * ratio;
                (
                    Rect { w, ..self },
                    Rect {
                        x: self.x + w,
                        w: self.w - w,
                        ..self
                    },
                )
            }
            Dir::Column => {
                let h = self.h * ratio;
                (
                    Rect { h, ..self },
                    Rect {
                        y: self.y + h,
                        h: self.h - h,
                        ..self
                    },
                )
            }
        }
    }

    fn extent(self, dir: Dir) -> f32 {
        match dir {
            Dir::Row => self.w,
            Dir::Column => self.h,
        }
    }
}

impl Layout {
    /// Every pane, left to right and top to bottom.
    pub fn leaves(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Layout::Leaf(address) => out.push(address),
            Layout::Split { a, b, .. } => {
                a.collect(out);
                b.collect(out);
            }
        }
    }

    /// The most panes side by side across the layout: the columns its narrowest width holds.
    pub fn columns(&self) -> usize {
        match self {
            Layout::Leaf(_) => 1,
            Layout::Split { dir, a, b, .. } => match dir {
                Dir::Row => a.columns() + b.columns(),
                Dir::Column => a.columns().max(b.columns()),
            },
        }
    }

    pub fn contains(&self, address: &str) -> bool {
        match self {
            Layout::Leaf(leaf) => leaf == address,
            Layout::Split { a, b, .. } => a.contains(address) || b.contains(address),
        }
    }

    fn first(&self) -> &str {
        match self {
            Layout::Leaf(address) => address,
            Layout::Split { a, .. } => a.first(),
        }
    }

    /// Splits the pane `at` in two, `new` second at half the space.
    pub fn split(&mut self, at: &str, dir: Dir, new: &str) -> bool {
        self.insert(at, dir, new, true)
    }

    /// Splits the pane `at` in two at half the space, `new` second when `after`, else first.
    pub fn insert(&mut self, at: &str, dir: Dir, new: &str, after: bool) -> bool {
        match self {
            Layout::Leaf(address) if address == at => {
                let old = Box::new(std::mem::replace(self, Layout::Leaf(String::new())));
                let new = Box::new(Layout::Leaf(new.to_owned()));
                let (a, b) = if after { (old, new) } else { (new, old) };
                *self = Layout::Split {
                    dir,
                    ratio: 0.5,
                    a,
                    b,
                };
                true
            }
            Layout::Leaf(_) => false,
            Layout::Split { a, b, .. } => {
                a.insert(at, dir, new, after) || b.insert(at, dir, new, after)
            }
        }
    }

    /// Exchanges two panes' places; every split keeps its ratio. False unless both are in the
    /// tree and differ.
    pub fn swap(&mut self, a: &str, b: &str) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.rename(&|leaf| {
            if leaf == a {
                Some(b.to_owned())
            } else if leaf == b {
                Some(a.to_owned())
            } else {
                None
            }
        });
        true
    }

    fn rename(&mut self, to: &dyn Fn(&str) -> Option<String>) {
        match self {
            Layout::Leaf(leaf) => {
                if let Some(new) = to(leaf) {
                    *leaf = new;
                }
            }
            Layout::Split { a, b, .. } => {
                a.rename(to);
                b.rename(to);
            }
        }
    }

    /// The pane's neighbor in its split: the first pane of the other child, the split's
    /// direction, and whether `leaf` is the second child. `None` for a lone or absent pane.
    pub fn sibling(&self, leaf: &str) -> Option<(String, Dir, bool)> {
        let Layout::Split { dir, a, b, .. } = self else {
            return None;
        };
        let is = |node: &Layout| matches!(node, Layout::Leaf(l) if l == leaf);
        if is(a) {
            Some((b.first().to_owned(), *dir, false))
        } else if is(b) {
            Some((a.first().to_owned(), *dir, true))
        } else {
            a.sibling(leaf).or_else(|| b.sibling(leaf))
        }
    }

    /// Takes a pane out; its sibling takes the split's place.
    pub fn remove(&mut self, address: &str) -> RemoveResult {
        match self {
            Layout::Leaf(leaf) if leaf == address => RemoveResult::Empty,
            Layout::Leaf(_) => RemoveResult::Absent,
            Layout::Split { a, b, .. } => {
                let keep = if matches!(&**a, Layout::Leaf(l) if l == address) {
                    Some(std::mem::replace(&mut **b, Layout::Leaf(String::new())))
                } else if matches!(&**b, Layout::Leaf(l) if l == address) {
                    Some(std::mem::replace(&mut **a, Layout::Leaf(String::new())))
                } else {
                    None
                };
                match keep {
                    Some(sibling) => {
                        let sibling_focus = sibling.first().to_owned();
                        *self = sibling;
                        RemoveResult::Removed { sibling_focus }
                    }
                    None => match a.remove(address) {
                        RemoveResult::Absent => b.remove(address),
                        removed => removed,
                    },
                }
            }
        }
    }

    /// Each pane's rectangle inside `area`, in `leaves` order.
    pub fn rects(&self, area: Rect) -> Vec<(String, Rect)> {
        let mut out = Vec::new();
        self.place(area, &mut out);
        out
    }

    fn place(&self, area: Rect, out: &mut Vec<(String, Rect)>) {
        match self {
            Layout::Leaf(address) => out.push((address.clone(), area)),
            Layout::Split { dir, ratio, a, b } => {
                let (ra, rb) = area.cut(*dir, *ratio);
                a.place(ra, out);
                b.place(rb, out);
            }
        }
    }

    /// The pane across `from`'s edge on that side: the nearest one overlapping it, then the one
    /// whose center is closest to `from`'s.
    pub fn neighbor(&self, from: &str, dir: Direction, area: Rect) -> Option<String> {
        const EPS: f32 = 0.5;
        let rects = self.rects(area);
        let (_, r) = rects.iter().find(|(a, _)| a == from)?;
        let (cx, cy) = (r.x + r.w / 2., r.y + r.h / 2.);
        rects
            .iter()
            .filter(|(a, _)| a != from)
            .filter_map(|(a, c)| {
                let (gap, off_center) = match dir {
                    Direction::Left => (r.x - (c.x + c.w), (c.y + c.h / 2. - cy).abs()),
                    Direction::Right => (c.x - (r.x + r.w), (c.y + c.h / 2. - cy).abs()),
                    Direction::Up => (r.y - (c.y + c.h), (c.x + c.w / 2. - cx).abs()),
                    Direction::Down => (c.y - (r.y + r.h), (c.x + c.w / 2. - cx).abs()),
                };
                let overlaps = match dir.axis() {
                    Dir::Row => c.y < r.y + r.h - EPS && c.y + c.h > r.y + EPS,
                    Dir::Column => c.x < r.x + r.w - EPS && c.x + c.w > r.x + EPS,
                };
                (gap > -EPS && overlaps).then_some((gap, off_center, a))
            })
            .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.total_cmp(&y.1)))
            .map(|(_, _, a)| a.clone())
    }

    /// Moves the boundary on `dir`'s side of `at` by `step` of `area` in that direction; with no
    /// boundary on that side, the one on the other side moves instead (tmux). False when no split
    /// runs along that axis, or when a pane that shrinks would go under `min` (width, height).
    pub fn resize(
        &mut self,
        at: &str,
        dir: Direction,
        step: f32,
        area: Rect,
        min: (f32, f32),
    ) -> bool {
        let mut path = Vec::new();
        if !self.path_to(at, &mut path) {
            return false;
        }
        // The splits along that axis from `at` up: (depth, `at` in `b`).
        let mut node = &*self;
        let mut rect = area;
        let mut splits = Vec::new();
        for (depth, &in_b) in path.iter().enumerate() {
            let Layout::Split {
                dir: d,
                ratio,
                a,
                b,
            } = node
            else {
                break;
            };
            if *d == dir.axis() {
                splits.push((depth, in_b, rect.extent(*d)));
            }
            let (ra, rb) = rect.cut(*d, *ratio);
            (node, rect) = if in_b { (&**b, rb) } else { (&**a, ra) };
        }
        let facing = |&&(_, in_b, _): &&(usize, bool, f32)| in_b != dir.forward();
        let Some(&(depth, _, extent)) = splits.iter().rev().find(facing).or(splits.last()) else {
            return false;
        };
        if extent <= 0. {
            return false;
        }
        let delta = step * area.extent(dir.axis()) / extent;
        let Layout::Split { ratio, .. } = self.node_mut(&path[..depth]) else {
            return false;
        };
        let new = if dir.forward() {
            *ratio + delta
        } else {
            *ratio - delta
        };
        self.set_ratio(&path[..depth], new, area, min)
    }

    /// Sets the ratio of the split at `path`; refused when it is no split, when the ratio is out
    /// of range, or when a pane that shrinks would go under `min` (width, height).
    pub fn set_ratio(&mut self, path: &[bool], new: f32, area: Rect, min: (f32, f32)) -> bool {
        if !(RATIO_MIN..=1. - RATIO_MIN).contains(&new) {
            return false;
        }
        let before = self.rects(area);
        let Layout::Split { ratio, .. } = self.node_mut(path) else {
            return false;
        };
        let old = std::mem::replace(ratio, new);
        let squeezed = self
            .rects(area)
            .iter()
            .zip(&before)
            .any(|((_, now), (_, was))| {
                (now.w < was.w && now.w < min.0) || (now.h < was.h && now.h < min.1)
            });
        if squeezed && let Layout::Split { ratio, .. } = self.node_mut(path) {
            *ratio = old;
        }
        !squeezed
    }

    /// Every split's boundary, parents first.
    pub fn dividers(&self, area: Rect) -> Vec<Divider> {
        let mut out = Vec::new();
        self.divide(area, &mut Vec::new(), &mut out);
        out
    }

    fn divide(&self, area: Rect, path: &mut Vec<bool>, out: &mut Vec<Divider>) {
        let Layout::Split { dir, ratio, a, b } = self else {
            return;
        };
        let (ra, rb) = area.cut(*dir, *ratio);
        out.push(Divider {
            path: path.clone(),
            dir: *dir,
            split: area,
            at: match dir {
                Dir::Row => rb.x,
                Dir::Column => rb.y,
            },
        });
        for (in_b, child, rect) in [(false, a, ra), (true, b, rb)] {
            path.push(in_b);
            child.divide(rect, path, out);
            path.pop();
        }
    }

    /// The turns from the root to `address`: false for `a`, true for `b`.
    fn path_to(&self, address: &str, path: &mut Vec<bool>) -> bool {
        match self {
            Layout::Leaf(leaf) => leaf == address,
            Layout::Split { a, b, .. } => {
                for (in_b, child) in [(false, a), (true, b)] {
                    path.push(in_b);
                    if child.path_to(address, path) {
                        return true;
                    }
                    path.pop();
                }
                false
            }
        }
    }

    fn node_mut(&mut self, path: &[bool]) -> &mut Layout {
        match (self, path.split_first()) {
            (Layout::Split { a, b, .. }, Some((&in_b, rest))) => {
                if in_b { b } else { a }.node_mut(rest)
            }
            (node, _) => node,
        }
    }

    /// Makes a loaded tree safe to lay out: ratios inside their range, NaN at half.
    pub fn sanitize(&mut self) {
        if let Layout::Split { ratio, a, b, .. } = self {
            *ratio = if ratio.is_finite() {
                ratio.clamp(RATIO_MIN, 1. - RATIO_MIN)
            } else {
                0.5
            };
            a.sanitize();
            b.sanitize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(a: &str) -> Layout {
        Layout::Leaf(a.into())
    }

    fn split(dir: Dir, a: Layout, b: Layout) -> Layout {
        Layout::Split {
            dir,
            ratio: 0.5,
            a: Box::new(a),
            b: Box::new(b),
        }
    }

    /// a | (b / c)
    fn three() -> Layout {
        split(
            Dir::Row,
            leaf("a"),
            split(Dir::Column, leaf("b"), leaf("c")),
        )
    }

    /// (a / c) | (b / d): a 2x2 grid.
    fn grid() -> Layout {
        split(
            Dir::Row,
            split(Dir::Column, leaf("a"), leaf("c")),
            split(Dir::Column, leaf("b"), leaf("d")),
        )
    }

    const AREA: Rect = Rect {
        x: 0.,
        y: 0.,
        w: 1000.,
        h: 600.,
    };

    #[test]
    fn columns_count_the_panes_side_by_side() {
        assert_eq!(leaf("a").columns(), 1);
        assert_eq!(three().columns(), 2, "{:?}", three());
        assert_eq!(grid().columns(), 2, "{:?}", grid());
        let wide = split(Dir::Row, leaf("a"), split(Dir::Row, leaf("b"), leaf("c")));
        assert_eq!(wide.columns(), 3);
    }

    #[test]
    fn split_then_leaves_in_order() {
        let mut layout = leaf("a");
        assert!(layout.split("a", Dir::Row, "b"));
        assert!(layout.split("a", Dir::Column, "c"));
        assert!(!layout.split("zz", Dir::Row, "d"));
        assert_eq!(layout.leaves(), ["a", "c", "b"]);
    }

    #[test]
    fn sibling_names_the_neighbor_and_side() {
        let layout = split(Dir::Row, leaf("x"), leaf("y"));
        assert_eq!(layout.sibling("y"), Some(("x".into(), Dir::Row, true)));
        assert_eq!(layout.sibling("x"), Some(("y".into(), Dir::Row, false)));
        assert_eq!(leaf("x").sibling("x"), None);
        assert_eq!(layout.sibling("zz"), None);
        // Deeper: the first pane of the sibling subtree.
        assert_eq!(three().sibling("a"), Some(("b".into(), Dir::Row, false)));
        assert_eq!(three().sibling("c"), Some(("b".into(), Dir::Column, true)));
    }

    #[test]
    fn insert_before_puts_the_new_leaf_first() {
        let mut layout = leaf("a");
        assert!(layout.insert("a", Dir::Column, "b", false));
        assert_eq!(layout, split(Dir::Column, leaf("b"), leaf("a")));
        assert!(layout.insert("a", Dir::Row, "c", true));
        assert_eq!(layout.leaves(), ["b", "a", "c"]);
        assert!(!layout.insert("zz", Dir::Row, "d", false));
    }

    #[test]
    fn remove_first_second_and_root_child() {
        let mut layout = three();
        assert_eq!(
            layout.remove("b"),
            RemoveResult::Removed {
                sibling_focus: "c".into()
            }
        );
        assert_eq!(layout, split(Dir::Row, leaf("a"), leaf("c")));

        let mut layout = three();
        assert_eq!(
            layout.remove("a"),
            RemoveResult::Removed {
                sibling_focus: "b".into()
            }
        );
        assert_eq!(layout, split(Dir::Column, leaf("b"), leaf("c")));

        let mut layout = leaf("a");
        assert_eq!(layout.remove("a"), RemoveResult::Empty);
        assert_eq!(three().remove("zz"), RemoveResult::Absent);
    }

    #[test]
    fn dividers_sit_on_each_boundary() {
        let dividers = three().dividers(AREA);
        assert_eq!(dividers.len(), 2);
        assert_eq!(dividers[0].path, Vec::<bool>::new());
        assert_eq!(dividers[0].dir, Dir::Row);
        assert_eq!(dividers[0].split, AREA);
        assert_eq!(dividers[0].at, 500.);
        assert_eq!(dividers[1].path, [true]);
        assert_eq!(dividers[1].dir, Dir::Column);
        assert_eq!(
            dividers[1].split,
            Rect {
                x: 500.,
                y: 0.,
                w: 500.,
                h: 600.
            }
        );
        assert_eq!(dividers[1].at, 300.);
    }

    /// A divider drag sets a split's ratio, refused when a pane would go under the minimum.
    #[test]
    fn set_ratio_respects_min() {
        let mut layout = three();
        assert!(layout.set_ratio(&[], 0.3, AREA, (100., 50.)));
        assert_eq!(layout.rects(AREA)[0].1.w, 300.);
        assert!(!layout.set_ratio(&[], 0.05, AREA, (100., 50.)));
        assert_eq!(layout.rects(AREA)[0].1.w, 300., "unchanged when refused");
        assert!(layout.set_ratio(&[true], 0.75, AREA, (100., 50.)));
        assert_eq!(layout.rects(AREA)[1].1.h, 450.);
        assert!(
            !layout.set_ratio(&[false], 0.5, AREA, (100., 50.)),
            "a leaf has no ratio"
        );
    }

    #[test]
    fn rects_split_the_area_by_ratio() {
        let mut layout = three();
        if let Layout::Split { ratio, .. } = &mut layout {
            *ratio = 0.25;
        }
        let rects = layout.rects(AREA);
        assert_eq!(
            rects[0],
            (
                "a".into(),
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 250.,
                    h: 600.
                }
            )
        );
        assert_eq!(
            rects[1],
            (
                "b".into(),
                Rect {
                    x: 250.,
                    y: 0.,
                    w: 750.,
                    h: 300.
                }
            )
        );
        assert_eq!(
            rects[2],
            (
                "c".into(),
                Rect {
                    x: 250.,
                    y: 300.,
                    w: 750.,
                    h: 300.
                }
            )
        );
    }

    #[test]
    fn neighbor_is_geometric() {
        let g = grid();
        assert_eq!(
            g.neighbor("a", Direction::Right, AREA).as_deref(),
            Some("b")
        );
        assert_eq!(g.neighbor("b", Direction::Down, AREA).as_deref(), Some("d"));
        assert_eq!(g.neighbor("d", Direction::Left, AREA).as_deref(), Some("c"));
        assert_eq!(g.neighbor("c", Direction::Up, AREA).as_deref(), Some("a"));
        assert_eq!(g.neighbor("a", Direction::Left, AREA), None);
        assert_eq!(g.neighbor("a", Direction::Up, AREA), None);
        // From the tall pane, right goes to the one nearest its center.
        let t = three();
        assert!(t.neighbor("a", Direction::Right, AREA).is_some());
    }

    #[test]
    fn resize_moves_the_right_boundary_and_respects_min() {
        let mut layout = three();
        // Growing `a` to the right moves the root boundary by 5 % of the width.
        assert!(layout.resize("a", Direction::Right, 0.05, AREA, (100., 50.)));
        let Layout::Split { ratio, .. } = &layout else {
            panic!()
        };
        assert!((ratio - 0.55).abs() < 1e-4);
        // `b` going down moves the inner boundary.
        assert!(layout.resize("b", Direction::Down, 0.05, AREA, (100., 50.)));
        // A boundary that would leave a pane under the minimum stays.
        let mut tight = three();
        assert!(!tight.resize("a", Direction::Left, 0.45, AREA, (100., 50.)));
        // No boundary on that side: the other one moves that way (tmux).
        let mut left = three();
        assert!(left.resize("a", Direction::Left, 0.05, AREA, (100., 50.)));
        assert_eq!(left.rects(AREA)[0].1.w, 450.);
        let mut up = three();
        assert!(up.resize("b", Direction::Up, 0.05, AREA, (100., 50.)));
        assert_eq!(up.rects(AREA)[1].1.h, 270.);
        // No split on that axis at all: nothing to move.
        assert!(!three().resize("a", Direction::Up, 0.05, AREA, (100., 50.)));
        assert!(!leaf("a").resize("a", Direction::Right, 0.05, AREA, (100., 50.)));
    }

    #[test]
    fn serde_round_trip() {
        let layout = three();
        let json = serde_json::to_string(&layout).unwrap();
        let back: Layout = serde_json::from_str(&json).unwrap();
        assert_eq!(back, layout);
    }

    #[test]
    fn swap_exchanges_two_leaves_and_keeps_ratios() {
        let mut l = three();
        if let Layout::Split { ratio, .. } = &mut l {
            *ratio = 0.3;
        }
        assert!(l.swap("a", "c"));
        let mut want = split(
            Dir::Row,
            leaf("c"),
            split(Dir::Column, leaf("b"), leaf("a")),
        );
        if let Layout::Split { ratio, .. } = &mut want {
            *ratio = 0.3;
        }
        assert_eq!(l, want);
    }

    #[test]
    fn swapping_an_absent_leaf_does_nothing() {
        let mut l = three();
        assert!(!l.swap("a", "zz"));
        assert!(!l.swap("a", "a"));
        assert_eq!(l, three());
    }
}
