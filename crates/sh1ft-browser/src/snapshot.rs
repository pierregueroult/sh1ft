//! The page's aria snapshot, its frames merged as Playwright's server merges them
//! (`ariaSnapshotWithBaseURIForFrame` in `packages/playwright-core/src/server/page.ts`): the
//! frame's tree, then for each `iframe` node it rendered, the frame behind it with the remaining
//! depth, grafted under that node. The merged tree is rendered by the first frame's instance.

use crate::inject::{self, FrameTree, Injected, Resolved, RootSpec};
use crate::{BrowserError, Page};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

/// While the document has no root yet, it is looked for again this often.
const NO_ROOT_PAUSE: Duration = Duration::from_millis(100);

/// How long an answer saying the document is gone waits for the frame's events to say so too.
const GONE_GRACE: Duration = Duration::from_millis(500);

/// What Chromium answers when a call reaches a document that is gone. `uniqueContextId not
/// found` is Chromium 159's answer to an evaluation in a world destroyed since, in the same
/// process or after a cross-process navigation (`a_destroyed_world_is_not_found`).
const GONE: [&str; 5] = [
    "uniqueContextId not found",
    "Cannot find context with specified id",
    "Execution context was destroyed",
    "Could not find object with given id",
    "Inspected target navigated or closed",
];

/// The YAML of the snapshot `Page::snapshot` describes; the caller bounds it by `deadline`.
/// A page that navigates during a whole snapshot is snapshotted again, once, on its new
/// document; a partial one answers `Navigated`, its target being gone with the old document.
pub(crate) async fn take(
    page: &Page,
    target: Option<&str>,
    depth: Option<u32>,
    deadline: Instant,
) -> Result<String, BrowserError> {
    // The frame the command reads: a reference's own frame, else the main frame.
    let watched = target
        .and_then(reference_seq)
        .and_then(|seq| inject::frame_of_seq(page, seq))
        .unwrap_or_else(|| page.main_frame_id().to_owned());
    let started = generation(page, &watched);
    let answer = match target {
        Some(target) => partial(page, target, depth, deadline).await,
        None => whole(page, depth, deadline).await,
    };
    let error = match answer {
        Err(error) if matches!(error, BrowserError::Navigated) || is_gone(&error) => error,
        answer => return answer,
    };
    // Chromium can say a context is gone before its events reach the page: the generation is
    // given a moment to move. One that does not is no navigation, and its error is the answer.
    let grace = deadline.min(Instant::now() + GONE_GRACE);
    let navigated = matches!(error, BrowserError::Navigated);
    if !navigated && !new_document(page, &watched, started, grace).await? {
        return Err(error);
    }
    if target.is_some() {
        return Err(BrowserError::Navigated);
    }
    // A whole snapshot: `watched` is the main frame.
    if !new_document(page, &watched, started, deadline).await? {
        return Err(BrowserError::Timeout("the new document".to_owned()));
    }
    whole(page, depth, deadline).await
}

/// A frame's generation, `None` while it has no context.
fn generation(page: &Page, frame_id: &str) -> Option<u64> {
    page.frame(frame_id).map(|frame| frame.generation)
}

/// Whether `frame_id`'s contexts are no longer those of `started` by `until`.
async fn new_document(
    page: &Page,
    frame_id: &str,
    started: Option<u64>,
    until: Instant,
) -> Result<bool, BrowserError> {
    // Opened before the first look, so a change meanwhile is never missed.
    let events = page.subscribe();
    while generation(page, frame_id) == started {
        let next = smol::future::or(
            async {
                events
                    .recv()
                    .await
                    .map(|_| true)
                    .map_err(|_| BrowserError::Closed)
            },
            async {
                smol::Timer::at(until).await;
                Ok(false)
            },
        );
        if !next.await? {
            return Ok(generation(page, frame_id) != started);
        }
    }
    Ok(true)
}

async fn whole(page: &Page, depth: Option<u32>, deadline: Instant) -> Result<String, BrowserError> {
    let (injected, tree) = document_tree(page, depth, deadline).await?;
    render(page, &injected, &tree).await
}

async fn partial(
    page: &Page,
    target: &str,
    depth: Option<u32>,
    deadline: Instant,
) -> Result<String, BrowserError> {
    let (injected, element) = element(page, target, deadline).await?;
    let tree = frame_tree(page, &injected, RootSpec::Element(element), depth, deadline)
        .await
        .map_err(|error| in_document(page, &injected, error))?
        .ok_or_else(|| missing(target))?;
    render(page, &injected, &tree).await
}

/// The answer for a target whose element is gone: a reference is stale, a selector matches
/// nothing.
fn missing(target: &str) -> BrowserError {
    if reference_seq(target).is_some() {
        BrowserError::StaleRef {
            reference: target.to_owned(),
        }
    } else {
        BrowserError::NoMatch {
            target: target.to_owned(),
            hint: None,
        }
    }
}

/// The merged tree, rendered by the instance of the frame it started from.
async fn render(page: &Page, injected: &Injected, tree: &Value) -> Result<String, BrowserError> {
    inject::render_yaml(page, injected, text(tree)?)
        .await
        .map_err(|error| in_document(page, injected, error))
}

/// The main frame's tree from its root, looked for again while the document has none.
async fn document_tree(
    page: &Page,
    depth: Option<u32>,
    deadline: Instant,
) -> Result<(Injected, Value), BrowserError> {
    loop {
        let injected = inject::instance(page, page.main_frame_id(), left(deadline)).await?;
        let tree = frame_tree(page, &injected, RootSpec::Body, depth, deadline)
            .await
            .map_err(|error| in_document(page, &injected, error))?;
        if let Some(tree) = tree {
            return Ok((injected, tree));
        }
        smol::Timer::after(NO_ROOT_PAUSE).await;
    }
}

/// The element `target` names, and the instance of its frame: a reference in its frame's
/// table, else a selector of the main frame, which must match exactly one element.
async fn element(
    page: &Page,
    target: &str,
    deadline: Instant,
) -> Result<(Injected, String), BrowserError> {
    let Some(seq) = reference_seq(target) else {
        let injected = inject::instance(page, page.main_frame_id(), left(deadline)).await?;
        let resolved = inject::resolve(page, &injected, target, true)
            .await
            .map_err(|error| in_document(page, &injected, error))?;
        return match resolved {
            Resolved::One(element) => Ok((injected, element)),
            Resolved::None => Err(BrowserError::NoMatch {
                target: target.to_owned(),
                hint: None,
            }),
            Resolved::Many { count, detail } => Err(BrowserError::StrictMode {
                target: target.to_owned(),
                count,
                detail,
            }),
        };
    };
    let stale = || BrowserError::StaleRef {
        reference: target.to_owned(),
    };
    let frame_id = inject::frame_of_seq(page, seq)
        .filter(|frame_id| page.frame(frame_id).is_some())
        .ok_or_else(stale)?;
    let injected = inject::instance(page, &frame_id, left(deadline)).await?;
    let element = inject::ref_of(page, &injected, target)
        .await
        .map_err(|error| in_document(page, &injected, error))?
        .ok_or_else(stale)?;
    Ok((injected, element))
}

/// The frame number of a reference (`e5` is 0, `f2e4` is 2), or `None` for anything else.
fn reference_seq(target: &str) -> Option<u32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (frame, number) = target.split_once('e')?;
    if !digits(number) {
        return None;
    }
    match frame.strip_prefix('f') {
        None if frame.is_empty() => Some(0),
        Some(seq) if digits(seq) => seq.parse().ok().filter(|&seq| seq > 0),
        _ => None,
    }
}

type Tree<'a> = Pin<Box<dyn Future<Output = Result<Option<Value>, BrowserError>> + 'a>>;

/// The snapshot of one frame from `root`, its iframes merged; `None` while the document has no
/// root. The task's counters are raised to the frame's highest reference once it is taken.
fn frame_tree<'a>(
    page: &'a Page,
    injected: &'a Injected,
    root: RootSpec,
    depth: Option<u32>,
    deadline: Instant,
) -> Tree<'a> {
    Box::pin(async move {
        let Some(mut snapshot) = inject::aria_snapshot_json(page, injected, root, depth).await?
        else {
            return Ok(None);
        };
        let highest = inject::highest_ref(page, injected).await?;
        page.record().raise(injected.seq, highest);
        // Only the iframes rendered, not those past the depth.
        let depths = snapshot["iframeDepths"].clone();
        let rendered = snapshot["iframeRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|reference| {
                let reference = reference.as_str()?;
                Some((reference.to_owned(), depths[reference].as_u64()?))
            });
        let mut frames = Vec::new();
        for (reference, at) in rendered.collect::<Vec<_>>() {
            let (levels, roots_only) = match below(depth, at) {
                Below::Nothing => continue,
                Below::Levels(levels) => (levels, false),
                Below::Roots => (Some(1), true),
            };
            if let Some(child) = child_tree(page, injected, &reference, levels, deadline).await {
                frames.push(FrameTree {
                    json: text(&child)?.to_owned(),
                    base_uri: child["baseURI"].clone(),
                    reference,
                    roots_only,
                });
            }
        }
        if !frames.is_empty() {
            let merged = inject::merge_frames(page, injected, text(&snapshot)?, &frames).await?;
            snapshot["json"] = Value::String(merged);
        }
        Ok(Some(snapshot))
    })
}

/// What a frame's snapshot shows under an iframe node at depth `at`.
#[derive(Debug, PartialEq, Eq)]
enum Below {
    /// The node is at the limit: none of the frame.
    Nothing,
    /// The frame's roots, without their children.
    Roots,
    /// These levels of the frame, or all of them.
    Levels(Option<u32>),
}

/// The frame's nodes sit one level below the iframe's. Playwright passes `depth - at - 1`,
/// whose 0 and negative values its script reads as "no limit"; sh1ft keeps to the limit.
fn below(depth: Option<u32>, at: u64) -> Below {
    let Some(depth) = depth else {
        return Below::Levels(None);
    };
    match u64::from(depth).checked_sub(at + 1) {
        None => Below::Nothing,
        Some(0) => Below::Roots,
        Some(levels) => Below::Levels(u32::try_from(levels).ok()),
    }
}

/// The snapshot of the frame behind the iframe `reference` of `parent`'s frame, or `None` when
/// it cannot be read (detached, crashed, not loaded): the iframe then stays a leaf.
async fn child_tree(
    page: &Page,
    parent: &Injected,
    reference: &str,
    depth: Option<u32>,
    deadline: Instant,
) -> Option<Value> {
    let element = inject::ref_of(page, parent, reference).await.ok()??;
    let node = page
        .queued(
            Some(&parent.session),
            "DOM.describeNode",
            json!({"objectId": element}),
        )
        .await
        .ok()?;
    let frame_id = node["node"]["frameId"].as_str()?;
    // A frame whose world is not there yet is not waited for.
    page.frame(frame_id)?.isolated?;
    let injected = inject::instance(page, frame_id, left(deadline))
        .await
        .ok()?;
    frame_tree(page, &injected, RootSpec::Body, depth, deadline)
        .await
        .ok()?
}

/// A snapshot's `json`, which comes as text.
fn text(snapshot: &Value) -> Result<&str, BrowserError> {
    snapshot["json"]
        .as_str()
        .ok_or_else(|| BrowserError::Protocol {
            code: 0,
            message: "the injected script failed: a snapshot without its tree".to_owned(),
        })
}

/// An error of a call into the instance's document: `Navigated` when that document is gone.
fn in_document(page: &Page, injected: &Injected, error: BrowserError) -> BrowserError {
    let moved = page.frame(&injected.frame_id).map(|f| f.generation) != Some(injected.generation);
    if moved {
        BrowserError::Navigated
    } else {
        error
    }
}

/// Whether Chromium answered that the context or the object is gone.
fn is_gone(error: &BrowserError) -> bool {
    matches!(error, BrowserError::Protocol { message, .. }
        if GONE.iter().any(|gone| message.contains(gone)))
}

fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_names_its_frame() {
        assert_eq!(reference_seq("e5"), Some(0));
        assert_eq!(reference_seq("f2e14"), Some(2));
        for not_one in [
            "", "e", "f2e", "fe5", "f0e5", "e5x", "x5", "button", "#e5", "f2x4",
        ] {
            assert_eq!(reference_seq(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_missing_target_is_stale_only_for_a_reference() {
        assert!(matches!(missing("f2e4"), BrowserError::StaleRef { .. }));
        assert!(matches!(
            missing("#lignes"),
            BrowserError::NoMatch { hint: None, .. }
        ));
    }

    #[test]
    fn a_context_gone_is_said_by_its_message() {
        let refused = |message: &str| BrowserError::Protocol {
            code: -32000,
            message: message.to_owned(),
        };
        for message in GONE {
            assert!(is_gone(&refused(message)), "{message}");
        }
        // Chromium 159's own words, captured by `a_destroyed_world_is_not_found`.
        assert!(is_gone(&BrowserError::Protocol {
            code: -32602,
            message: "uniqueContextId not found".to_owned(),
        }));
        assert!(
            !is_gone(&refused("invalid uniqueContextId")),
            "a malformed id is no navigation"
        );
        assert!(!is_gone(&refused("Invalid parameters")));
        assert!(!is_gone(&BrowserError::Closed));
    }

    #[test]
    fn a_frame_below_an_iframe_keeps_to_the_depth() {
        assert_eq!(below(None, 7), Below::Levels(None));
        assert_eq!(
            below(Some(1), 1),
            Below::Nothing,
            "the iframe is at the limit"
        );
        assert_eq!(below(Some(1), 4), Below::Nothing);
        assert_eq!(below(Some(2), 1), Below::Roots);
        assert_eq!(below(Some(5), 1), Below::Levels(Some(3)));
    }
}
