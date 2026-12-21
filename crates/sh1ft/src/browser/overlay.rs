//! What the browser pane shows over the frame, as plain data: the running gesture's intent, the
//! gestures so far as chips, the take control pill and the viewport chip. Drawn by `paint`, over
//! the frame, never in the page. Every word comes from an agent or a page: each goes through
//! the one-line cleaning before it is kept here.

use sh1ft_browser::{Control, Viewport};

use crate::api::handlers::one_line;
use crate::diff::review::sanitize;
use crate::face::{Face, face_of};
use crate::window::browsers::{Gesture, GestureResult};

/// The intent's sentence, in chars, before it is cut with `…`.
const INTENT_MAX: usize = 120;
/// A gesture's words (`goto <url>`), in chars.
const WORDS_MAX: usize = 48;
/// A failed gesture's reason, in chars.
const REASON_MAX: usize = 240;
/// The chips the strip keeps, the newest.
const CHIPS_MAX: usize = 12;

/// How a chip's gesture ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChipState {
    Running,
    Done,
    /// With the reason the agent received.
    Failed(String),
}

/// One chip of the history: a gesture, or the same gesture repeated in a row by the same actor
/// with the same result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub words: String,
    pub count: usize,
    pub state: ChipState,
    /// The agent's face; `None` for the owner's own gestures.
    pub face: Option<Face>,
}

impl Chip {
    /// `reload ×3`, or the words alone.
    pub fn label(&self) -> String {
        if self.count > 1 {
            format!("{} ×{}", self.words, self.count)
        } else {
            self.words.clone()
        }
    }
}

/// What the pill at the bottom right offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPill {
    /// "Prendre la main".
    Take,
    /// "Rendre la main".
    Give,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overlay {
    /// The running agent gesture: its intent, if the agent gave one, and its words.
    pub intent_pill: Option<(Option<String>, String)>,
    /// The face of the agent behind the intent pill.
    pub agent_face: Option<Face>,
    /// Oldest first.
    pub history_chips: Vec<Chip>,
    /// `None` until an agent drives the browser, and while nobody holds it.
    pub control_pill: Option<ControlPill>,
    /// `1280×800 · clair`.
    pub viewport_chip: String,
}

impl Overlay {
    /// The overlay for a browser's `history` (oldest first). `seed` gives an agent terminal's
    /// face seed, as the sidebar draws its face.
    pub fn from(
        history: &[Gesture],
        control: Control,
        viewport: Viewport,
        scheme: &str,
        seed: &dyn Fn(&str) -> String,
    ) -> Overlay {
        let face = |agent: &Option<String>| agent.as_deref().map(|a| face_of(&seed(a)));
        let running = history
            .iter()
            .rev()
            .find(|g| g.agent.is_some() && matches!(g.result, GestureResult::Running));
        let driven = history.iter().any(|g| g.agent.is_some());
        let control_pill = match control {
            Control::Owner => Some(ControlPill::Give),
            Control::Shared => driven.then_some(ControlPill::Take),
        };
        Overlay {
            intent_pill: running.map(|g| {
                let intent = g.intent.as_deref().map(|i| plain(i, INTENT_MAX));
                (intent.filter(|i| !i.is_empty()), plain(&g.words, WORDS_MAX))
            }),
            agent_face: running.and_then(|g| face(&g.agent)),
            history_chips: chips(history, &face),
            control_pill,
            viewport_chip: format!("{}×{} · {scheme}", viewport.width, viewport.height),
        }
    }
}

/// The history as chips, oldest first, the latest [`CHIPS_MAX`]: a gesture the same actor
/// repeats with the same result folds into the chip before it.
fn chips(history: &[Gesture], face: &dyn Fn(&Option<String>) -> Option<Face>) -> Vec<Chip> {
    let mut chips: Vec<Chip> = Vec::new();
    let mut previous: Option<&Gesture> = None;
    for gesture in history {
        let state = match &gesture.result {
            GestureResult::Running => ChipState::Running,
            GestureResult::Done => ChipState::Done,
            GestureResult::Failed(reason) => ChipState::Failed(plain(reason, REASON_MAX)),
        };
        let words = plain(&gesture.words, WORDS_MAX);
        let folds = previous.is_some_and(|p| p.agent == gesture.agent)
            && chips
                .last()
                .is_some_and(|last| last.words == words && last.state == state);
        match chips.last_mut() {
            Some(last) if folds => last.count += 1,
            _ => chips.push(Chip {
                words,
                count: 1,
                state,
                face: face(&gesture.agent),
            }),
        }
        previous = Some(gesture);
    }
    let extra = chips.len().saturating_sub(CHIPS_MAX);
    chips.drain(..extra);
    chips
}

/// `text` as one plain line: line breaks become spaces, control and reordering characters go
/// ([`one_line`], then [`sanitize`]), and past `max` chars it ends with `…`.
pub(crate) fn plain(text: &str, max: usize) -> String {
    let flat = sanitize(&one_line(text));
    let flat = flat.trim();
    if flat.chars().count() <= max {
        return flat.to_owned();
    }
    let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn gesture(agent: Option<&str>, words: &str, result: GestureResult) -> Gesture {
        Gesture {
            agent: agent.map(str::to_owned),
            words: words.into(),
            intent: None,
            at: Instant::now(),
            result,
        }
    }

    fn overlay(history: &[Gesture], control: Control) -> Overlay {
        Overlay::from(
            history,
            control,
            Viewport::DEFAULT,
            "clair",
            &|agent: &str| agent.to_owned(),
        )
    }

    #[test]
    fn the_intent_pill_shows_the_running_gesture() {
        let mut running = gesture(Some("t1"), "goto /login", GestureResult::Running);
        running.intent = Some("Valide avec le compte démo".into());
        let history = [gesture(Some("t1"), "open /", GestureResult::Done), running];
        let shown = overlay(&history, Control::Shared);
        assert_eq!(
            shown.intent_pill,
            Some((
                Some("Valide avec le compte démo".into()),
                "goto /login".into()
            ))
        );
        assert_eq!(shown.agent_face, Some(face_of("t1")));
        let done = [gesture(Some("t1"), "open /", GestureResult::Done)];
        assert_eq!(overlay(&done, Control::Shared).intent_pill, None);
        let owner = [gesture(None, "reload", GestureResult::Running)];
        assert_eq!(
            overlay(&owner, Control::Shared).intent_pill,
            None,
            "the owner's gesture has no pill"
        );
    }

    #[test]
    fn without_intent_only_the_gesture_shows() {
        let mut blank = gesture(Some("t1"), "reload", GestureResult::Running);
        blank.intent = Some(" \n ".into());
        for history in [
            [gesture(Some("t1"), "reload", GestureResult::Running)],
            [blank],
        ] {
            assert_eq!(
                overlay(&history, Control::Shared).intent_pill,
                Some((None, "reload".into()))
            );
        }
    }

    #[test]
    fn repeated_gestures_fold() {
        let history = [
            gesture(Some("t1"), "open /", GestureResult::Done),
            gesture(Some("t1"), "reload", GestureResult::Done),
            gesture(Some("t1"), "reload", GestureResult::Done),
            gesture(Some("t1"), "reload", GestureResult::Done),
            gesture(Some("t2"), "reload", GestureResult::Done),
            gesture(None, "reload", GestureResult::Done),
            gesture(Some("t2"), "reload", GestureResult::Running),
        ];
        let labels: Vec<String> = overlay(&history, Control::Shared)
            .history_chips
            .iter()
            .map(Chip::label)
            .collect();
        assert_eq!(
            labels,
            ["open /", "reload ×3", "reload", "reload", "reload"],
            "another agent, the owner and another result each start a chip"
        );
    }

    #[test]
    fn a_failed_gesture_keeps_its_reason() {
        let failed = GestureResult::Failed("goto http://127.0.0.1:9/: load did not fire".into());
        let history = [
            gesture(Some("t1"), "goto /", GestureResult::Done),
            gesture(Some("t1"), "goto /", failed),
        ];
        let chips = overlay(&history, Control::Shared).history_chips;
        assert_eq!(chips.len(), 2, "a failure never folds into a success");
        assert_eq!(
            chips[1].state,
            ChipState::Failed("goto http://127.0.0.1:9/: load did not fire".into())
        );
    }

    #[test]
    fn taking_control_swaps_the_pill() {
        let idle: [Gesture; 0] = [];
        assert_eq!(overlay(&idle, Control::Shared).control_pill, None);
        let owner = [gesture(None, "reload", GestureResult::Done)];
        assert_eq!(
            overlay(&owner, Control::Shared).control_pill,
            None,
            "no agent drives it"
        );
        let driven = [gesture(Some("t1"), "reload", GestureResult::Done)];
        assert_eq!(
            overlay(&driven, Control::Shared).control_pill,
            Some(ControlPill::Take)
        );
        assert_eq!(
            overlay(&driven, Control::Owner).control_pill,
            Some(ControlPill::Give)
        );
        assert_eq!(
            overlay(&idle, Control::Owner).control_pill,
            Some(ControlPill::Give),
            "held control can always be given back"
        );
    }

    #[test]
    fn the_viewport_chip_reads_size_and_scheme() {
        assert_eq!(
            overlay(&[], Control::Shared).viewport_chip,
            "1280×800 · clair"
        );
        let small = Viewport {
            width: 390,
            height: 844,
            scale: 3.,
        };
        let chip = Overlay::from(&[], Control::Shared, small, "sombre", &|a: &str| a.into());
        assert_eq!(chip.viewport_chip, "390×844 · sombre");
    }

    #[test]
    fn the_intent_is_drawn_as_one_plain_line() {
        let mut running = gesture(
            Some("t1"),
            "goto https://brumelonde.example/\u{1b}[2J\u{202e}x",
            GestureResult::Running,
        );
        running.intent = Some(format!(
            "Valide\navec\tle\u{2028}compte\u{1b}[31m \u{2066}démo{}",
            "!".repeat(200)
        ));
        let shown = overlay(&[running], Control::Shared);
        let Some((Some(intent), words)) = shown.intent_pill else {
            panic!("no intent pill");
        };
        assert!(
            intent.starts_with("Valide avec le compte[31m démo!"),
            "{intent}"
        );
        assert_eq!(intent.chars().count(), INTENT_MAX);
        assert!(intent.ends_with('…'), "{intent}");
        assert_eq!(words, "goto https://brumelonde.example/[2Jx");
        let chip = &shown.history_chips[0].words;
        assert_eq!(chip, &words);
        for text in [&intent, &words] {
            assert!(
                !text.chars().any(|c| c.is_control()
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_long_url_is_cut_in_its_chip() {
        let url = format!("goto https://brumelonde.example/{}", "a".repeat(400));
        let chips = overlay(
            &[gesture(Some("t1"), &url, GestureResult::Done)],
            Control::Shared,
        )
        .history_chips;
        assert_eq!(chips[0].words.chars().count(), WORDS_MAX);
        assert!(chips[0].words.ends_with('…'));
    }

    #[test]
    fn the_strip_keeps_the_newest_chips() {
        let history: Vec<Gesture> = (0..30)
            .map(|n| gesture(Some("t1"), &format!("goto /{n}"), GestureResult::Done))
            .collect();
        let chips = overlay(&history, Control::Shared).history_chips;
        assert_eq!(chips.len(), CHIPS_MAX);
        assert_eq!(chips[0].words, "goto /18");
        assert_eq!(chips[CHIPS_MAX - 1].words, "goto /29");
    }
}
