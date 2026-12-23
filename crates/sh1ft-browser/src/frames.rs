//! The frames of the task's pages and their execution contexts: the default one and the
//! isolated `sh1ft` world the password watcher's registration makes in each document.

use crate::Event;
use serde_json::Value;
use std::collections::HashMap;

/// The world the watcher's registration creates in every document of an installed session.
pub(crate) const WORLD: &str = "sh1ft";

/// One frame: the session its document runs in and the ids of its two contexts there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameInfo {
    pub frame_id: String,
    pub session: String,
    /// The `sh1ft` world.
    pub isolated: Option<i64>,
    /// The world's `uniqueId`: what a call names it by, since a numeric id can name another
    /// context after a cross-process navigation. Set and cleared with `isolated`.
    pub isolated_unique: Option<String>,
    /// The page's own context.
    pub default: Option<i64>,
    /// Its `uniqueId`, set and cleared with `default`.
    pub default_unique: Option<String>,
    /// Changes whenever a context of the frame comes or goes: whatever was made in an older
    /// generation is gone. Never reused, even by a frame that comes back.
    pub generation: u64,
}

/// Every frame with a context, by frame id; fed by the pump from `Runtime` and `Target` events.
#[derive(Debug, Default)]
pub struct Frames {
    frames: HashMap<String, FrameInfo>,
    /// The page's main frame, whose id is its target's.
    main: Option<String>,
    generation: u64,
}

impl Frames {
    pub fn by_frame(&self, id: &str) -> Option<&FrameInfo> {
        self.frames.get(id)
    }

    pub fn main(&self) -> Option<&FrameInfo> {
        self.main.as_deref().and_then(|id| self.by_frame(id))
    }

    pub(crate) fn set_main(&mut self, frame_id: &str) {
        self.main = Some(frame_id.to_owned());
    }

    /// Takes the events that change contexts; any other is ignored.
    pub(crate) fn observe(&mut self, event: &Event) {
        let params = &event.params;
        // A page attaches at browser level: its end is reported without a session.
        if event.method == "Target.detachedFromTarget" {
            if let Some(detached) = params["sessionId"].as_str() {
                self.frames.retain(|_, frame| frame.session != detached);
            }
            return;
        }
        let Some(session) = event.session.as_deref() else {
            return;
        };
        match event.method.as_str() {
            "Runtime.executionContextCreated" => self.created(session, &params["context"]),
            "Runtime.executionContextDestroyed" => {
                if let Some(id) = params["executionContextId"].as_i64() {
                    self.destroyed(session, id);
                }
            }
            "Runtime.executionContextsCleared" => self.cleared(session),
            _ => {}
        }
    }

    fn created(&mut self, session: &str, context: &Value) {
        let aux = &context["auxData"];
        let (Some(frame_id), Some(id)) = (aux["frameId"].as_str(), context["id"].as_i64()) else {
            return;
        };
        let default = aux["isDefault"] == true;
        let world = aux["type"] == "isolated" && context["name"] == WORLD;
        if !default && !world {
            return;
        }
        let generation = self.next_generation();
        let frame = self
            .frames
            .entry(frame_id.to_owned())
            .or_insert_with(|| FrameInfo {
                frame_id: frame_id.to_owned(),
                session: session.to_owned(),
                isolated: None,
                isolated_unique: None,
                default: None,
                default_unique: None,
                generation,
            });
        if frame.session != session {
            // The frame moved to another renderer: its old contexts are gone with it.
            frame.session = session.to_owned();
            frame.isolated = None;
            frame.isolated_unique = None;
            frame.default = None;
            frame.default_unique = None;
        }
        let unique = context["uniqueId"].as_str().map(str::to_owned);
        if default {
            frame.default = Some(id);
            frame.default_unique = unique;
        } else {
            frame.isolated = Some(id);
            frame.isolated_unique = unique;
        }
        frame.generation = generation;
    }

    fn destroyed(&mut self, session: &str, id: i64) {
        let generation = self.next_generation();
        for frame in self.frames.values_mut() {
            if frame.session != session {
                continue;
            }
            if frame.default == Some(id) {
                frame.default = None;
                frame.default_unique = None;
                frame.generation = generation;
            }
            if frame.isolated == Some(id) {
                frame.isolated = None;
                frame.isolated_unique = None;
                frame.generation = generation;
            }
        }
        self.forget_empty();
    }

    fn cleared(&mut self, session: &str) {
        let generation = self.next_generation();
        for frame in self.frames.values_mut() {
            if frame.session == session {
                frame.default = None;
                frame.default_unique = None;
                frame.isolated = None;
                frame.isolated_unique = None;
                frame.generation = generation;
            }
        }
        self.forget_empty();
    }

    /// A frame with no context left is forgotten (its number, if any, is kept by the page).
    fn forget_empty(&mut self) {
        self.frames
            .retain(|_, frame| frame.default.is_some() || frame.isolated.is_some());
    }

    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(session: Option<&str>, method: &str, params: Value) -> Event {
        Event {
            session: session.map(str::to_owned),
            method: method.into(),
            params,
        }
    }

    fn created(session: &str, id: i64, frame: &str, world: Option<&str>) -> Event {
        let (kind, name) = world.map_or(("default", ""), |name| ("isolated", name));
        let context = json!({
            "id": id,
            "uniqueId": format!("{session}-{id}"),
            "name": name,
            "origin": "http://127.0.0.1:8000",
            "auxData": {"frameId": frame, "isDefault": world.is_none(), "type": kind},
        });
        event(
            Some(session),
            "Runtime.executionContextCreated",
            json!({"context": context}),
        )
    }

    fn destroyed(session: &str, id: i64) -> Event {
        event(
            Some(session),
            "Runtime.executionContextDestroyed",
            json!({"executionContextId": id}),
        )
    }

    fn contexts(frames: &Frames, frame: &str) -> Option<(String, Option<i64>, Option<i64>)> {
        frames
            .by_frame(frame)
            .map(|f| (f.session.clone(), f.default, f.isolated))
    }

    fn world(frames: &Frames, frame: &str) -> Option<(Option<i64>, Option<String>)> {
        frames
            .by_frame(frame)
            .map(|f| (f.isolated, f.isolated_unique.clone()))
    }

    /// The world's unique id comes and goes with its numeric one, and only the world's.
    #[test]
    fn the_world_keeps_its_unique_id() {
        let mut frames = Frames::default();
        frames.observe(&created("S1", 1, "F1", None));
        assert_eq!(
            world(&frames, "F1"),
            Some((None, None)),
            "not the page's own"
        );
        frames.observe(&created("S1", 2, "F1", Some("sh1ft")));
        frames.observe(&created("S1", 3, "F1", Some("another extension")));
        assert_eq!(world(&frames, "F1"), Some((Some(2), Some("S1-2".into()))));
        frames.observe(&destroyed("S1", 2));
        assert_eq!(world(&frames, "F1"), Some((None, None)));
        frames.observe(&created("S1", 4, "F1", Some("sh1ft")));
        frames.observe(&event(
            Some("S1"),
            "Runtime.executionContextsCleared",
            json!({}),
        ));
        assert_eq!(world(&frames, "F1"), None);
        frames.observe(&created("S1", 5, "F2", Some("sh1ft")));
        frames.observe(&created("S2", 5, "F2", None));
        assert_eq!(
            world(&frames, "F2"),
            Some((None, None)),
            "moved to another renderer"
        );
    }

    /// The page's own context keeps its unique id the same way, for `eval`.
    #[test]
    fn the_default_context_keeps_its_unique_id() {
        let mut frames = Frames::default();
        let unique = |frames: &Frames| frames.by_frame("F1").map(|f| f.default_unique.clone());
        frames.observe(&created("S1", 1, "F1", None));
        frames.observe(&created("S1", 2, "F1", Some("sh1ft")));
        assert_eq!(unique(&frames), Some(Some("S1-1".into())));
        frames.observe(&destroyed("S1", 1));
        assert_eq!(unique(&frames), Some(None));
        frames.observe(&created("S1", 3, "F1", None));
        frames.observe(&created("S2", 4, "F1", Some("sh1ft")));
        assert_eq!(unique(&frames), Some(None), "moved to another renderer");
        frames.observe(&created("S2", 5, "F1", None));
        frames.observe(&event(
            Some("S2"),
            "Runtime.executionContextsCleared",
            json!({}),
        ));
        assert_eq!(unique(&frames), None);
    }

    #[test]
    fn contexts_fill_and_clear_the_registry() {
        let mut frames = Frames::default();
        frames.set_main("F1");
        frames.observe(&created("S1", 1, "F1", None));
        frames.observe(&created("S1", 2, "F1", Some("sh1ft")));
        frames.observe(&created("S1", 3, "F1", Some("another extension")));
        // The same context id in another renderer, another session.
        frames.observe(&created("S2", 2, "F2", Some("sh1ft")));
        frames.observe(&created("S2", 1, "F2", None));
        assert_eq!(
            contexts(&frames, "F1"),
            Some(("S1".into(), Some(1), Some(2)))
        );
        assert_eq!(
            contexts(&frames, "F2"),
            Some(("S2".into(), Some(1), Some(2)))
        );
        let main = frames.main().expect("the main frame");
        assert_eq!(main.frame_id, "F1");
        let before = main.generation;

        // Another world's end, or another session's, changes nothing.
        frames.observe(&destroyed("S1", 3));
        frames.observe(&destroyed("S9", 2));
        assert_eq!(frames.main().expect("main").generation, before);

        frames.observe(&destroyed("S1", 2));
        let main = frames.main().expect("main");
        assert_eq!((main.default, main.isolated), (Some(1), None));
        assert!(
            main.generation > before,
            "a destroyed world bumps the frame"
        );
        let destroyed_at = main.generation;
        frames.observe(&created("S1", 4, "F1", Some("sh1ft")));
        let main = frames.main().expect("main");
        assert_eq!(main.isolated, Some(4));
        assert!(main.generation > destroyed_at);

        // Cleared per session: F1's contexts go, F2's stay.
        frames.observe(&event(
            Some("S1"),
            "Runtime.executionContextsCleared",
            json!({}),
        ));
        assert_eq!(contexts(&frames, "F1"), None);
        assert!(frames.main().is_none());
        assert_eq!(
            contexts(&frames, "F2"),
            Some(("S2".into(), Some(1), Some(2)))
        );

        // A detached target drops its session's frames, whichever session reports it.
        frames.observe(&event(
            Some("S1"),
            "Target.detachedFromTarget",
            json!({"sessionId": "S2", "targetId": "F2"}),
        ));
        assert_eq!(contexts(&frames, "F2"), None);
    }

    /// A frame swapped to another renderer (an iframe that becomes out-of-process) keeps only
    /// the contexts of its new session, and a recreated frame never reuses a generation.
    #[test]
    fn a_frame_that_moves_keeps_only_its_new_contexts() {
        let mut frames = Frames::default();
        frames.observe(&created("S1", 1, "F2", None));
        frames.observe(&created("S1", 2, "F2", Some("sh1ft")));
        let first = frames.by_frame("F2").expect("F2").generation;
        frames.observe(&created("S2", 7, "F2", None));
        assert_eq!(contexts(&frames, "F2"), Some(("S2".into(), Some(7), None)));
        // The old session's late end no longer touches the frame.
        let moved = frames.by_frame("F2").expect("F2").generation;
        assert!(moved > first);
        frames.observe(&destroyed("S1", 2));
        assert_eq!(frames.by_frame("F2").expect("F2").generation, moved);

        frames.observe(&destroyed("S2", 7));
        assert_eq!(contexts(&frames, "F2"), None, "no context left: no entry");
        frames.observe(&created("S2", 8, "F2", None));
        assert!(frames.by_frame("F2").expect("F2").generation > moved);
        // A browser-level event has no frame.
        frames.observe(&event(None, "Runtime.executionContextsCleared", json!({})));
        assert!(frames.by_frame("F2").is_some());
    }

    /// A page attaches at browser level, so its end (a popup closed) comes without a session.
    #[test]
    fn a_page_detached_at_browser_level_leaves_the_registry() {
        let mut frames = Frames::default();
        frames.observe(&created("P2", 1, "T2", None));
        frames.observe(&created("P2", 2, "T2", Some("sh1ft")));
        frames.observe(&created("P1", 3, "T1", None));
        frames.observe(&event(
            None,
            "Target.detachedFromTarget",
            json!({"sessionId": "P2", "targetId": "T2"}),
        ));
        assert_eq!(contexts(&frames, "T2"), None);
        assert_eq!(contexts(&frames, "T1"), Some(("P1".into(), Some(3), None)));
    }
}
