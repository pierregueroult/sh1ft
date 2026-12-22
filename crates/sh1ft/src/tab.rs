//! A task: its panes laid out in a tree, and the ones minimized onto its shelf.

use serde::{Deserialize, Serialize};

use crate::layout::{Dir, Layout, RemoveResult};

/// A pane taken out of the tree, and where it was: beside which pane, in which direction, on
/// which side.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shelved {
    pub leaf: String,
    /// The first pane of its sibling when it left; `None` when it had none.
    pub beside: Option<String>,
    pub dir: Dir,
    /// It was the second child of its split: right of or below `beside`.
    pub after: bool,
}

/// Panes split side by side or stacked, one of them focused, others on the shelf.
#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub id: u64,
    /// 16 lower-case hex characters, given at creation and kept in `ui.json`: unlike `id`, it
    /// survives a relaunch, so it can name the task's browser profile.
    pub key: String,
    /// `cmd-<number>` selects it; 0 for none.
    pub number: u8,
    pub layout: Layout,
    /// Always a pane of `layout`.
    pub focused: String,
    /// The focused pane fills the tab.
    pub zoomed: bool,
    /// In the order the panes were minimized.
    pub shelf: Vec<Shelved>,
}

impl Tab {
    /// Every pane of the task: the tree's, then the shelf's.
    pub fn leaves(&self) -> Vec<&str> {
        let mut out = self.visible();
        out.extend(self.shelf.iter().map(|s| s.leaf.as_str()));
        out
    }

    /// The panes in the tree, left to right and top to bottom.
    pub fn visible(&self) -> Vec<&str> {
        self.layout.leaves()
    }

    /// Whether the pane is in the tree or on the shelf.
    pub fn holds(&self, leaf: &str) -> bool {
        self.layout.contains(leaf) || self.shelf.iter().any(|s| s.leaf == leaf)
    }

    /// Takes a pane of the tree onto the shelf; its sibling gets the focus if it had it. False
    /// for a pane not in the tree, or the last one there.
    pub fn minimize(&mut self, leaf: &str) -> bool {
        let Some((beside, dir, after)) = self.layout.sibling(leaf) else {
            return false;
        };
        let RemoveResult::Removed { sibling_focus } = self.layout.remove(leaf) else {
            return false;
        };
        if self.focused == leaf {
            self.focused = sibling_focus;
        }
        self.zoomed = false;
        self.shelf.push(Shelved {
            leaf: leaf.to_owned(),
            beside: Some(beside),
            dir,
            after,
        });
        true
    }

    /// Puts the `i`th shelved pane back beside the pane it left, in the same direction, else
    /// right of the focused one, and focuses it.
    pub fn restore(&mut self, i: usize) -> Option<String> {
        if i >= self.shelf.len() {
            return None;
        }
        let Shelved {
            leaf,
            beside,
            dir,
            after,
        } = self.shelf.remove(i);
        let placed = beside
            .filter(|b| self.layout.contains(b))
            .is_some_and(|b| self.layout.insert(&b, dir, &leaf, after));
        if !placed {
            let focused = self.focused.clone();
            self.layout.insert(&focused, Dir::Row, &leaf, true);
        }
        self.focused = leaf.clone();
        self.zoomed = false;
        Some(leaf)
    }

    /// Drops a pane from the tree or the shelf. The tree's last pane going, the first shelved
    /// one comes back in its place; `Empty` only when no pane is left at all.
    pub fn forget(&mut self, leaf: &str) -> RemoveResult {
        self.forget_back(leaf, 0)
    }

    /// [`Tab::forget`], shelf pane `back` (the first when out of range) coming back when the
    /// tree's last pane goes: a tree is never empty while the shelf holds a pane.
    pub fn forget_back(&mut self, leaf: &str, back: usize) -> RemoveResult {
        if let Some(i) = self.shelf.iter().position(|s| s.leaf == leaf) {
            self.shelf.remove(i);
            return RemoveResult::Removed {
                sibling_focus: self.focused.clone(),
            };
        }
        match self.layout.remove(leaf) {
            RemoveResult::Removed { sibling_focus } => {
                let filled_left = self.focused == leaf;
                if filled_left {
                    self.focused = sibling_focus.clone();
                }
                // The filled pane going, or the last one it hid, leaves nothing to fill.
                if filled_left || matches!(self.layout, Layout::Leaf(_)) {
                    self.zoomed = false;
                }
                RemoveResult::Removed { sibling_focus }
            }
            RemoveResult::Empty if !self.shelf.is_empty() => {
                let i = if back < self.shelf.len() { back } else { 0 };
                let back = self.shelf.remove(i).leaf;
                self.layout = Layout::Leaf(back.clone());
                self.focused = back.clone();
                self.zoomed = false;
                RemoveResult::Removed {
                    sibling_focus: back,
                }
            }
            other => other,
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

    fn tab(layout: Layout, focused: &str) -> Tab {
        Tab {
            id: 1,
            key: "0123456789abcdef".into(),
            number: 1,
            layout,
            focused: focused.into(),
            zoomed: false,
            shelf: Vec::new(),
        }
    }

    /// x | y | z, focus on x.
    fn three() -> Tab {
        tab(
            split(Dir::Row, leaf("x"), split(Dir::Row, leaf("y"), leaf("z"))),
            "x",
        )
    }

    #[test]
    fn minimizing_takes_the_card_away_and_remembers_its_place() {
        let mut t = tab(split(Dir::Column, leaf("x"), leaf("y")), "y");
        t.zoomed = true;
        assert!(t.minimize("y"));
        assert_eq!(t.layout, leaf("x"));
        assert_eq!(t.focused, "x", "the sibling takes the focus");
        assert!(!t.zoomed);
        assert_eq!(
            t.shelf,
            [Shelved {
                leaf: "y".into(),
                beside: Some("x".into()),
                dir: Dir::Column,
                after: true,
            }]
        );
        assert_eq!(t.visible(), ["x"]);
        assert_eq!(t.leaves(), ["x", "y"]);
        assert!(t.holds("y") && t.holds("x") && !t.holds("zz"));
        assert!(!t.minimize("y"), "already on the shelf");
        // A pane without the focus leaves it where it is.
        let mut t = three();
        assert!(t.minimize("z"));
        assert_eq!(t.focused, "x");
    }

    #[test]
    fn the_last_visible_pane_cannot_be_minimized() {
        let mut t = tab(leaf("x"), "x");
        assert!(!t.minimize("x"));
        assert_eq!(t.layout, leaf("x"));
        assert!(t.shelf.is_empty());
    }

    #[test]
    fn restore_puts_it_back_where_it_was() {
        let original = split(Dir::Row, leaf("x"), leaf("y"));
        let mut t = tab(original.clone(), "y");
        assert!(t.minimize("x"));
        assert_eq!(t.restore(0).as_deref(), Some("x"));
        assert_eq!(t.layout, original);
        assert_eq!(t.focused, "x");
        assert!(t.shelf.is_empty());
        assert_eq!(t.restore(0), None, "nothing left on the shelf");
    }

    #[test]
    fn restore_falls_back_right_of_the_focused_pane() {
        let mut t = three();
        assert!(t.minimize("x"));
        assert!(matches!(t.forget("y"), RemoveResult::Removed { .. }));
        assert_eq!(t.focused, "z");
        assert_eq!(t.restore(0).as_deref(), Some("x"));
        assert_eq!(t.layout, split(Dir::Row, leaf("z"), leaf("x")));
        assert_eq!(t.focused, "x");
    }

    #[test]
    fn forgetting_the_last_card_brings_back_a_shelved_one() {
        let mut t = tab(split(Dir::Row, leaf("x"), leaf("y")), "x");
        assert!(t.minimize("y"));
        assert!(matches!(t.forget("x"), RemoveResult::Removed { .. }));
        assert_eq!(t.layout, leaf("y"));
        assert_eq!(t.focused, "y");
        assert!(t.shelf.is_empty());
        assert_eq!(t.forget("y"), RemoveResult::Empty);
        assert_eq!(t.forget("zz"), RemoveResult::Absent);
    }

    #[test]
    fn forgetting_a_shelved_pane_keeps_the_tree() {
        let mut t = three();
        assert!(t.minimize("z"));
        let before = t.layout.clone();
        assert!(matches!(t.forget("z"), RemoveResult::Removed { .. }));
        assert_eq!(t.layout, before);
        assert!(t.shelf.is_empty());
        assert_eq!(t.focused, "x");
    }
}
