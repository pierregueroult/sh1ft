//! What the prefix's keys do, for the panel that shows them while the prefix waits (as Neovim's
//! which-key does).

use gpui::{IntoElement, ParentElement, Styled, div, px};
use sh1ft_config::BindAction;

use crate::keymap::{Command, Prefix, command};
use crate::theme::{self, Chrome};
use crate::window::GotoTab;

/// The actions the palette does not list, with their label.
const MORE: [(&str, &str); 2] = [
    ("palette", "Command Palette"),
    ("open_config", "Open Config"),
];

/// One line of the panel: the keys, then what they do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub keys: String,
    pub label: String,
}

/// The prefix's keys, in the palette's order of actions; the tab keys folded into one line per
/// keyboard row, then the texts.
pub fn hints(prefix: &Prefix) -> Vec<Hint> {
    let mut binds: Vec<(&str, &Command)> = prefix.binds().collect();
    // Shortest first, then by name: `h` before `left`.
    binds.sort_by(|a, b| (a.0.len(), a.0).cmp(&(b.0.len(), b.0)));
    let labels = crate::palette::ACTIONS.iter().chain(MORE.iter());
    let actions = labels.filter_map(|(name, label)| {
        let run = command(&BindAction::Action((*name).into(), None))?;
        let keys: Vec<&str> = binds
            .iter()
            .filter(|(_, c)| **c == run)
            .map(|(k, _)| *k)
            .collect();
        (!keys.is_empty()).then(|| Hint {
            keys: keys.join(" "),
            label: (*label).into(),
        })
    });
    actions
        .chain(tab_rows(&binds))
        .chain(texts(&binds))
        .collect()
}

/// The tab keys, one line per keyboard row: the digits, then the rest (AZERTY's).
fn tab_rows(binds: &[(&str, &Command)]) -> Vec<Hint> {
    let mut tabs: Vec<(usize, &str)> = binds
        .iter()
        .filter_map(|(key, c)| match c {
            Command::Action(a) => a.as_any().downcast_ref::<GotoTab>().map(|g| (g.0, *key)),
            Command::Text(_) => None,
        })
        .collect();
    tabs.sort();
    let (digits, others): (Vec<_>, Vec<_>) = tabs
        .into_iter()
        .partition(|(_, key)| key.chars().all(|ch| ch.is_ascii_digit()));
    [digits, others]
        .into_iter()
        .filter_map(|row| {
            let first = row.first()?.1;
            let last = row.last()?.1;
            Some(Hint {
                keys: if row.len() == 1 {
                    first.into()
                } else {
                    format!("{first}…{last}")
                },
                label: "Go to task".into(),
            })
        })
        .collect()
}

fn texts(binds: &[(&str, &Command)]) -> Vec<Hint> {
    binds
        .iter()
        .filter_map(|(key, c)| match c {
            Command::Text(text) => Some(Hint {
                keys: (*key).into(),
                label: format!("Type {text:?}"),
            }),
            Command::Action(_) => None,
        })
        .collect()
}

/// Lines in one column of the panel.
const COLUMN: usize = 10;

/// The prefix's corner of the window: what it waits for, and once it has waited a moment, the
/// keys it takes.
pub(crate) fn corner(chip: String, hints: Option<Vec<Hint>>, c: &Chrome) -> impl IntoElement {
    div()
        .absolute()
        .right(px(theme::GAP * 3.))
        .bottom(px(theme::GAP * 3.))
        .flex()
        .flex_col()
        .items_end()
        .gap(px(theme::GAP))
        .children(hints.map(|hints| panel(hints, c)))
        .child(theme::chip(chip, c.accent))
}

fn panel(hints: Vec<Hint>, c: &Chrome) -> impl IntoElement {
    let columns = hints.chunks(COLUMN).map(|column| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(column.iter().map(|hint| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(36.))
                            .flex_none()
                            .text_color(c.accent)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(hint.keys.clone()),
                    )
                    .child(div().text_color(c.muted).child(hint.label.clone()))
            }))
    });
    theme::overlay(c)
        .flex()
        .flex_row()
        .gap(px(24.))
        .px(px(14.))
        .py(px(12.))
        .text_size(px(theme::TEXT_XS))
        .children(columns)
}

#[cfg(test)]
mod tests {
    use sh1ft_config::{BindAction, Config, KeymapMode, Trigger};

    use super::*;

    fn hint(keys: &str, label: &str) -> Hint {
        Hint {
            keys: keys.into(),
            label: label.into(),
        }
    }

    fn defaults() -> Vec<Hint> {
        let config = Config {
            keymap: KeymapMode::Prefix,
            ..Config::default()
        };
        hints(&Prefix::from_config(&config))
    }

    #[test]
    fn the_default_keys_read_in_the_palette_order() {
        let list = defaults();
        assert_eq!(list[0], hint("c", "New task"));
        assert!(list.contains(&hint("-", "Split right")));
        assert!(list.contains(&hint("a", "Go to next waiting agent")));
        assert!(list.contains(&hint("H", "Resize pane left")));
        assert!(list.contains(&hint("r", "Reload config")));
        assert!(list.contains(&hint("+", "Add pane")));
        assert!(list.contains(&hint("m", "Minimize pane")));
        assert!(list.contains(&hint("z", "Fill pane")));
        assert!(list.iter().any(|h| h.label == "Move pane left"), "{list:?}");
    }

    #[test]
    fn the_tab_keys_fold_into_one_line_per_row() {
        let list = defaults();
        let tabs: Vec<&Hint> = list.iter().filter(|h| h.label == "Go to task").collect();
        assert_eq!(
            tabs,
            [&hint("1…9", "Go to task"), &hint("&…ç", "Go to task")]
        );
    }

    #[test]
    fn a_text_says_what_it_types() {
        let config = Config {
            keymap: KeymapMode::Prefix,
            prefix_binds: vec![(
                Trigger::parse("t").unwrap(),
                BindAction::Text("make\r".into()),
            )],
            ..Config::default()
        };
        assert!(hints(&Prefix::from_config(&config)).contains(&hint("t", "Type \"make\\r\"")));
    }
}
