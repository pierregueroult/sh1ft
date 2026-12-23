//! What the browser pane shows over the frame, as plain data: the running gesture's intent, the
//! gestures so far as chips, the page's bugs, the take control pill and the viewport chip.
//! Drawn by `paint`, over the frame, never in the page. Every word comes from an agent or a
//! page: each goes through the one-line cleaning before it is kept here.

use sh1ft_browser::{Control, RequestEntry, Viewport};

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
/// The bug chips at the strip's right end; the others are counted in `+N`.
const BUG_CHIPS_MAX: usize = 3;
/// A failed request's path, in chars.
const PATH_MAX: usize = 40;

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
    /// The bugs the answers of its gestures carried: a red count when not zero.
    pub bugs: u32,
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

/// One of the page's bugs since its last navigation, at the strip's right end: a click opens
/// its text over the frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BugChip {
    /// The console's errors, uncaught exceptions included.
    Console { errors: u32 },
    /// A failed request: its number in the task's record, its status (`None` for a load that
    /// failed), its URL's path.
    Request {
        n: u64,
        status: Option<u16>,
        path: String,
    },
}

impl BugChip {
    /// `● 1 erreur`, `● 500 /api/session`, `● échec /health`.
    pub fn label(&self) -> String {
        match self {
            BugChip::Console { errors: 1 } => "● 1 erreur".into(),
            BugChip::Console { errors } => format!("● {errors} erreurs"),
            BugChip::Request {
                status: Some(status),
                path,
                ..
            } => format!("● {status} {path}"),
            BugChip::Request { path, .. } => format!("● échec {path}"),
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
    /// The page's bugs, at most [`BUG_CHIPS_MAX`]: the console's first, then the newest
    /// failed requests.
    pub bug_chips: Vec<BugChip>,
    /// The failed requests left out of `bug_chips`, shown as `+N`.
    pub bugs_folded: usize,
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
            bug_chips: Vec::new(),
            bugs_folded: 0,
        }
    }

    /// With the page's bugs since its last navigation: its `console_errors`, and its failed
    /// `requests`, oldest first.
    pub fn with_bugs(mut self, console_errors: u32, requests: &[RequestEntry]) -> Overlay {
        let console = (console_errors > 0).then_some(BugChip::Console {
            errors: console_errors,
        });
        let room = BUG_CHIPS_MAX - usize::from(console.is_some());
        let shown = requests.len().min(room);
        self.bugs_folded = requests.len() - shown;
        self.bug_chips = console
            .into_iter()
            .chain(
                requests[requests.len() - shown..]
                    .iter()
                    .map(|r| BugChip::Request {
                        n: r.n,
                        status: r.status,
                        path: plain(url_path(&r.url), PATH_MAX),
                    }),
            )
            .collect();
        self
    }
}

/// The path of `url`, without its scheme, host, query or fragment; `/` when it has none.
fn url_path(url: &str) -> &str {
    let after_host = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest.find('/').map_or("", |at| &rest[at..]));
    let path = after_host.split(['?', '#']).next().unwrap_or_default();
    if path.is_empty() { "/" } else { path }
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
            Some(last) if folds => {
                last.count += 1;
                last.bugs = last.bugs.saturating_add(gesture.bugs);
            }
            _ => chips.push(Chip {
                words,
                count: 1,
                state,
                face: face(&gesture.agent),
                bugs: gesture.bugs,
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
            bugs: 0,
        }
    }

    fn request(n: u64, status: Option<u16>, url: &str) -> RequestEntry {
        RequestEntry {
            n,
            request_id: format!("r{n}"),
            session: "s1".into(),
            loader_id: "l1".into(),
            method: "GET".into(),
            url: url.into(),
            resource: "Fetch".into(),
            status,
            failure: status
                .is_none()
                .then(|| "net::ERR_CONNECTION_REFUSED".into()),
            canceled: false,
            size: None,
            started: Instant::now(),
            ended: None,
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            mime: None,
            after_mark: true,
            owner_control: false,
            has_post_data: false,
        }
    }

    fn bug_labels(overlay: &Overlay) -> Vec<String> {
        overlay.bug_chips.iter().map(BugChip::label).collect()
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

    #[test]
    fn a_gesture_after_bugs_carries_its_count() {
        let mut buggy = gesture(Some("t1"), "click e31", GestureResult::Done);
        buggy.bugs = 2;
        let history = [gesture(Some("t1"), "open /", GestureResult::Done), buggy];
        let chips = overlay(&history, Control::Shared).history_chips;
        assert_eq!(chips[0].bugs, 0, "no bug after it");
        assert_eq!(chips[1].bugs, 2);
        let (mut one, mut three) = (
            gesture(Some("t1"), "reload", GestureResult::Done),
            gesture(Some("t1"), "reload", GestureResult::Done),
        );
        (one.bugs, three.bugs) = (1, 3);
        let folded = overlay(&[one, three], Control::Shared).history_chips;
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].bugs, 4, "a folded chip adds its gestures' counts");
    }

    #[test]
    fn bug_chips_stop_at_three_then_fold() {
        let requests: Vec<RequestEntry> = (1..=4)
            .map(|n| request(n, Some(500), &format!("http://localhost:3000/api/{n}")))
            .collect();
        let shown = overlay(&[], Control::Shared).with_bugs(1, &requests);
        assert_eq!(
            bug_labels(&shown),
            ["● 1 erreur", "● 500 /api/3", "● 500 /api/4"],
            "the console's chip, then the newest requests"
        );
        assert_eq!(shown.bugs_folded, 2);
        let shown = overlay(&[], Control::Shared).with_bugs(0, &requests);
        assert_eq!(
            bug_labels(&shown),
            ["● 500 /api/2", "● 500 /api/3", "● 500 /api/4"]
        );
        assert_eq!(shown.bugs_folded, 1);
        let errors = overlay(&[], Control::Shared).with_bugs(2, &requests[..1]);
        assert_eq!(bug_labels(&errors), ["● 2 erreurs", "● 500 /api/1"]);
        assert_eq!(errors.bugs_folded, 0);
        let clean = overlay(&[], Control::Shared).with_bugs(0, &[]);
        assert!(clean.bug_chips.is_empty());
        assert_eq!(clean.bugs_folded, 0);
    }

    #[test]
    fn a_request_chip_reads_status_and_path() {
        let session = request(
            12,
            Some(500),
            "http://localhost:3000/api/session?token=Hôtel#top",
        );
        let shown = overlay(&[], Control::Shared).with_bugs(0, &[session]);
        assert_eq!(
            shown.bug_chips,
            [BugChip::Request {
                n: 12,
                status: Some(500),
                path: "/api/session".into(),
            }]
        );
        assert_eq!(bug_labels(&shown), ["● 500 /api/session"]);
        let refused = request(13, None, "http://localhost:4000");
        let shown = overlay(&[], Control::Shared).with_bugs(0, &[refused]);
        assert_eq!(bug_labels(&shown), ["● échec /"], "a load that failed");
        let hostile = request(
            14,
            Some(404),
            &format!(
                "https://brumelonde.example/\u{202e}spa\n\u{1b}[2J{}",
                "a".repeat(200)
            ),
        );
        let shown = overlay(&[], Control::Shared).with_bugs(0, &[hostile]);
        let BugChip::Request { path, .. } = &shown.bug_chips[0] else {
            panic!("not a request chip");
        };
        assert!(path.starts_with("/spa [2Jaaa"), "{path}");
        assert_eq!(path.chars().count(), PATH_MAX);
        assert!(path.ends_with('…'), "{path}");
    }
}
