//! `screenshot <target>`: the element's box once it is visible and stable, as Playwright's
//! `screenshotElement` takes it (`packages/playwright-core/src/server/screenshotter.ts`), its
//! clip in the document's coordinates across out-of-process iframes.

use crate::inject;
use crate::page::before;
use crate::target::{self, Element, left};
use crate::{BrowserError, Page, base64};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Playwright's pauses between two tries of an element that is not ready, then the last one
/// over and over.
const RETRY_PAUSES: [u64; 5] = [0, 20, 100, 100, 500];

/// The longest one check of the states waits: an element that has not settled by then is not
/// stable this try.
const STATES_WAIT: Duration = Duration::from_secs(1);

/// A rectangle in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// Why a try did not capture: a state Playwright names, retried until the deadline.
#[derive(Debug)]
enum NotReady {
    State(String),
    Error(BrowserError),
}

/// The PNG of `target`'s element and its label, tried until `deadline`.
pub(crate) async fn capture(
    page: &Page,
    target: &str,
    deadline: Instant,
) -> Result<(Vec<u8>, String), BrowserError> {
    let mut tries = 0;
    let mut label = target::parse(target)?.label();
    let missing = loop {
        let pause = RETRY_PAUSES[tries.min(RETRY_PAUSES.len() - 1)];
        tries += 1;
        smol::Timer::after(Duration::from_millis(pause)).await;
        let element = target::element(page, target, deadline).await?;
        label.clone_from(&element.label);
        let missing = match attempt(page, &element, deadline).await {
            Ok(png) => return Ok((png, label)),
            Err(NotReady::Error(error)) => return Err(error),
            Err(NotReady::State(missing)) => missing,
        };
        let next = RETRY_PAUSES[tries.min(RETRY_PAUSES.len() - 1)];
        if Instant::now() + Duration::from_millis(next) >= deadline {
            break missing;
        }
    };
    Err(BrowserError::Timeout(format!(
        "{label}: {}",
        state(&missing)
    )))
}

const CAPTURE: &str = "the element's capture";

/// One try: the states, the scroll, the quads, the capture. Unlike Playwright, the element is
/// also scrolled into view before its states are checked: a frame of another site out of view
/// gets no animation frame, and its element's `stable` check would never answer.
async fn attempt(page: &Page, element: &Element, deadline: Instant) -> Result<Vec<u8>, NotReady> {
    let chain = frame_chain(page, element, deadline).await?;
    let object = json!({"objectId": element.object});
    scroll(page, element, &object).await?;
    let states = inject::element_states(
        page,
        &element.injected,
        &element.object,
        &["visible", "stable"],
        chain.visible,
    );
    let until = deadline.min(Instant::now() + STATES_WAIT);
    let checked = before(until, states, String::new).await;
    match checked {
        Ok(Ok(())) => {}
        Ok(Err(missing)) => return Err(NotReady::State(missing)),
        Err(BrowserError::Timeout(_)) => return Err(NotReady::State("stable".to_owned())),
        Err(error) => return Err(NotReady::Error(error)),
    }
    // The place is measured in the capture turn: another capture's override would move it.
    let _turn = page
        .capture_turn(deadline, CAPTURE)
        .await
        .map_err(NotReady::Error)?;
    scroll(page, element, &object).await?;
    let quads = page
        .queued(Some(&element.session), "DOM.getContentQuads", object)
        .await
        .map_err(scroll_error)?;
    let Some(bounds) = bounds(&quads["quads"]) else {
        return Err(NotReady::State("visible".to_owned()));
    };
    // The owners' offsets are read after the scroll, which can move them.
    let offset = offsets(page, &chain.crossings).await?;
    let metrics = page
        .queued(Some(page.session()), "Page.getLayoutMetrics", json!({}))
        .await
        .map_err(NotReady::Error)?;
    let scrolled_by = |key: &str| metrics["cssVisualViewport"][key].as_f64().unwrap_or(0.);
    let rect = enclosing(Rect {
        x: bounds.x + offset.0 + scrolled_by("pageX"),
        y: bounds.y + offset.1 + scrolled_by("pageY"),
        ..bounds
    });
    let viewport = page.viewport();
    let fits = rect.width <= f64::from(viewport.width) && rect.height <= f64::from(viewport.height);
    let params = json!({
        "format": "png",
        "clip": {"x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height, "scale": 1},
        "captureBeyondViewport": !fits,
    });
    let shot = page
        .capture_in_turn(params, true, deadline, CAPTURE)
        .await
        .map_err(NotReady::Error)?;
    shot["data"]
        .as_str()
        .and_then(base64::decode)
        .ok_or_else(|| {
            NotReady::Error(BrowserError::Protocol {
                code: 0,
                message: "the screenshot is not base64".into(),
            })
        })
}

async fn scroll(page: &Page, element: &Element, object: &Value) -> Result<(), NotReady> {
    page.queued(
        Some(&element.session),
        "DOM.scrollIntoViewIfNeeded",
        object.clone(),
    )
    .await
    .map(drop)
    .map_err(scroll_error)
}

/// What Chromium's scroll and quads say of an element that cannot be shown: Playwright reads
/// the same two messages (`crPage.ts`).
fn scroll_error(error: BrowserError) -> NotReady {
    match &error {
        BrowserError::Protocol { message, .. }
            if message.contains("Node does not have a layout object") =>
        {
            NotReady::State("visible".to_owned())
        }
        BrowserError::Protocol { message, .. } if message.contains("Node is detached") => {
            NotReady::State("notconnected".to_owned())
        }
        _ => NotReady::Error(error),
    }
}

/// The element's frames up to the main one: whether every owner element on the way is
/// visible, and each owner whose frame runs in another session (an out-of-process iframe),
/// whose quads start at that frame's own viewport.
struct Chain {
    visible: bool,
    crossings: Vec<Owner>,
}

/// An `iframe` element, by its backend node id in its parent's session.
struct Owner {
    session: String,
    backend: Value,
}

async fn frame_chain(page: &Page, element: &Element, deadline: Instant) -> Result<Chain, NotReady> {
    let mut chain = Chain {
        visible: true,
        crossings: Vec::new(),
    };
    let mut frame_id = element.frame_id.clone();
    let mut session = element.session.clone();
    while frame_id != page.main_frame_id() {
        let Some(parent) = parent_of(page, &session, &frame_id).await? else {
            break;
        };
        let parent_session = page
            .frame(&parent)
            .map(|frame| frame.session)
            .ok_or(NotReady::State("notconnected".to_owned()))?;
        let owner = page
            .queued(
                Some(&parent_session),
                "DOM.getFrameOwner",
                json!({"frameId": frame_id}),
            )
            .await
            .map_err(|_| NotReady::State("notconnected".to_owned()))?;
        let owner = Owner {
            session: parent_session.clone(),
            backend: owner["backendNodeId"].clone(),
        };
        if chain.visible && !owner_visible(page, &parent, &owner, deadline).await? {
            chain.visible = false;
        }
        if parent_session != session {
            chain.crossings.push(owner);
        }
        frame_id = parent;
        session = parent_session;
    }
    Ok(chain)
}

/// The parent of `frame_id`, from the frame tree of its session; `None` for a top frame.
async fn parent_of(page: &Page, session: &str, frame_id: &str) -> Result<Option<String>, NotReady> {
    let tree = page
        .queued(Some(session), "Page.getFrameTree", json!({}))
        .await
        .map_err(NotReady::Error)?;
    let mut nodes = vec![&tree["frameTree"]];
    while let Some(node) = nodes.pop() {
        if node["frame"]["id"] == frame_id {
            return Ok(node["frame"]["parentId"].as_str().map(str::to_owned));
        }
        nodes.extend(node["childFrames"].as_array().into_iter().flatten());
    }
    Err(NotReady::State("notconnected".to_owned()))
}

/// Playwright's `isElementVisible` of the owner, read by the script in its frame's world.
async fn owner_visible(
    page: &Page,
    frame_id: &str,
    owner: &Owner,
    deadline: Instant,
) -> Result<bool, NotReady> {
    let frame = page
        .frame(frame_id)
        .ok_or(NotReady::State("notconnected".to_owned()))?;
    let context = frame
        .isolated
        .ok_or(NotReady::State("notconnected".to_owned()))?;
    let injected = inject::instance(page, frame_id, left(deadline))
        .await
        .map_err(NotReady::Error)?;
    let scope = page.scope();
    let resolved = page
        .queued(
            Some(&owner.session),
            "DOM.resolveNode",
            json!({
                "backendNodeId": owner.backend,
                "executionContextId": context,
                "objectGroup": scope.group(&owner.session),
            }),
        )
        .await
        .map_err(|_| NotReady::State("notconnected".to_owned()))?;
    let object = resolved["object"]["objectId"]
        .as_str()
        .ok_or(NotReady::State("notconnected".to_owned()))?;
    let states = inject::element_states(page, &injected, object, &["visible"], true)
        .await
        .map_err(NotReady::Error)?;
    Ok(states.is_ok())
}

/// The sum of the owners' content box origins, each in its parent's viewport.
async fn offsets(page: &Page, owners: &[Owner]) -> Result<(f64, f64), NotReady> {
    let mut offset = (0., 0.);
    for owner in owners {
        let model = page
            .queued(
                Some(&owner.session),
                "DOM.getBoxModel",
                json!({"backendNodeId": owner.backend}),
            )
            .await
            .map_err(|_| NotReady::State("visible".to_owned()))?;
        let content = &model["model"]["content"];
        let (Some(x), Some(y)) = (content[0].as_f64(), content[1].as_f64()) else {
            return Err(NotReady::State("visible".to_owned()));
        };
        offset = (offset.0 + x, offset.1 + y);
    }
    Ok(offset)
}

/// The bounds of every quad (8 numbers each); `None` without a quad or with an empty box.
fn bounds(quads: &Value) -> Option<Rect> {
    let points: Vec<f64> = quads
        .as_array()?
        .iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    let xs = points.iter().step_by(2);
    let ys = points.iter().skip(1).step_by(2);
    let (left, right) = xs.fold((f64::MAX, f64::MIN), |(l, r), &x| (l.min(x), r.max(x)));
    let (top, bottom) = ys.fold((f64::MAX, f64::MIN), |(t, b), &y| (t.min(y), b.max(y)));
    let rect = Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    };
    (rect.width > 0. && rect.height > 0.).then_some(rect)
}

/// Playwright's `enclosingIntRect`: the smallest whole-pixel rectangle around `rect`, a
/// thousandth of a pixel forgiven.
fn enclosing(rect: Rect) -> Rect {
    let x = (rect.x + 1e-3).floor();
    let y = (rect.y + 1e-3).floor();
    let right = (rect.x + rect.width - 1e-3).ceil();
    let bottom = (rect.y + rect.height - 1e-3).ceil();
    Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    }
}

/// A missing state as the error says it.
fn state(missing: &str) -> String {
    match missing {
        "visible" => "not visible".to_owned(),
        "stable" => "not stable".to_owned(),
        "notconnected" => "not connected".to_owned(),
        other => format!("not {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quads_bounds_are_enclosed_in_whole_pixels() {
        let quads = json!([[10.5, 20.0, 110.2, 20.0, 110.2, 50.0, 10.5, 50.0]]);
        let rect = bounds(&quads).expect("a box");
        assert_eq!(
            enclosing(rect),
            Rect {
                x: 10.,
                y: 20.,
                width: 101.,
                height: 30.
            }
        );
        assert_eq!(bounds(&json!([])), None);
        assert_eq!(
            bounds(&json!([[5, 5, 5, 5, 5, 5, 5, 5]])),
            None,
            "an empty box"
        );
    }

    #[test]
    fn a_missing_state_is_said_as_playwright_says_it() {
        assert_eq!(state("visible"), "not visible");
        assert_eq!(state("stable"), "not stable");
        assert_eq!(state("notconnected"), "not connected");
    }
}
