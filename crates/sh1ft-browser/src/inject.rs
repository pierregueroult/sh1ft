//! Playwright's injected script, run in the `sh1ft` world of each frame. The script is internal
//! API: every call sh1ft makes into it, every method and hook it names, is in this file and in
//! `wrapper.js`, so a pin that renames one fails here (`tests/inject.rs`).

use crate::scope::{self, Scope};
use crate::{BrowserError, Page};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The script, as `cargo xtask playwright` extracted it from the pinned `playwright-core`.
pub const SOURCE: &str = include_str!("../vendor/playwright/injected.js");

/// sh1ft's code, evaluated after `SOURCE` in the same function scope.
const WRAPPER_JS: &str = include_str!("wrapper.js");

/// Where a full snapshot starts: Playwright's own root.
const BODY: &str = "body,frameset,:root:not(html)";

/// The script's instance in one frame's `sh1ft` world, valid while the frame's generation holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Injected {
    pub frame_id: String,
    pub session: String,
    pub context: i64,
    /// The object the wrapper returns: the instance, sh1ft's reference table and the hooks.
    pub object: String,
    /// The frame's number in references: 0 for the main frame.
    pub seq: u32,
    pub generation: u64,
}

/// What a page keeps of its frames' instances: the frame numbers for the browser's life, and
/// the instance of each frame used.
#[derive(Debug, Default)]
pub(crate) struct Instances {
    seqs: HashMap<String, u32>,
    live: HashMap<String, Injected>,
}

/// The root of a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootSpec {
    /// Playwright's `body,frameset,:root:not(html)`.
    Body,
    /// An element of the instance's world, by `objectId`.
    Element(String),
}

/// What a selector found in a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// The element's `objectId` in the instance's world.
    One(String),
    None,
    /// Several, in strict mode: how many, and Playwright's message, which lists them.
    Many {
        count: u64,
        detail: String,
    },
}

/// The instance of `frame_id`'s current document: the one already made while the frame's
/// generation holds, else a new one. A frame whose `sh1ft` world is not there yet, or a page too
/// busy to run the evaluation, is waited for until `timeout`.
pub async fn instance(
    page: &Page,
    frame_id: &str,
    timeout: Duration,
) -> Result<Injected, BrowserError> {
    let deadline = Instant::now() + timeout;
    // Opened before the first look, so a context created meanwhile is never missed.
    let events = page.subscribe();
    let late = || BrowserError::Timeout(format!("the sh1ft world of frame {frame_id}"));
    loop {
        let frame = page.frame(frame_id);
        let world = frame.and_then(|f| Some((f.isolated?, f.isolated_unique.clone()?, f)));
        if let Some((context, unique, frame)) = world {
            let cached = page.instances().live.get(frame_id).cloned();
            if let Some(cached) = cached.filter(|c| c.generation == frame.generation) {
                return Ok(cached);
            }
            let seq = frame_seq(page, frame_id);
            let floor = page.record().ref_floor(seq);
            let evaluated = smol::future::or(
                evaluate_wrapper(page, &frame.session, &unique, seq, floor),
                async {
                    smol::Timer::at(deadline).await;
                    Err(late())
                },
            );
            match evaluated.await {
                // Made in a document that has gone meanwhile: its successor is tried.
                Ok(_) if moved(page, frame_id, frame.generation) => {
                    if Instant::now() >= deadline {
                        return Err(late());
                    }
                    continue;
                }
                Ok(object) => {
                    let injected = Injected {
                        frame_id: frame_id.to_owned(),
                        session: frame.session,
                        context,
                        object,
                        seq,
                        generation: frame.generation,
                    };
                    let mut instances = page.instances();
                    instances.live.retain(|id, _| page.frame(id).is_some());
                    instances.live.insert(frame_id.to_owned(), injected.clone());
                    return Ok(injected);
                }
                // The document changed during the evaluation: its successor is tried.
                Err(_) if moved(page, frame_id, frame.generation) && Instant::now() < deadline => {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let next = smol::future::or(
            async {
                events
                    .recv()
                    .await
                    .map_err(|_| BrowserError::Closed)
                    .map(drop)
            },
            async {
                smol::Timer::at(deadline).await;
                Err(late())
            },
        );
        next.await?;
    }
}

/// 0 for the main frame; any other takes the task's next number on its first use and keeps it
/// for the browser's life.
fn frame_seq(page: &Page, frame_id: &str) -> u32 {
    if frame_id == page.main_frame_id() {
        return 0;
    }
    *page
        .instances()
        .seqs
        .entry(frame_id.to_owned())
        .or_insert_with(|| page.record().next_frame_seq())
}

/// The frame that took `seq`, while the page knows it; 0 is the main frame.
pub(crate) fn frame_of_seq(page: &Page, seq: u32) -> Option<String> {
    if seq == 0 {
        return Some(page.main_frame_id().to_owned());
    }
    let instances = page.instances();
    let (frame_id, _) = instances.seqs.iter().find(|&(_, &taken)| taken == seq)?;
    Some(frame_id.clone())
}

fn moved(page: &Page, frame_id: &str, generation: u64) -> bool {
    page.frame(frame_id).map(|f| f.generation) != Some(generation)
}

/// The wrapper: the source, then sh1ft's code with its options and floor, in one function.
fn wrapper(seq: u32, floor: u64) -> String {
    let options = json!({
        "isUnderTest": false,
        "sdkLanguage": "javascript",
        "testIdAttributeName": "data-testid",
        "stableRafCount": 1,
        "browserName": "chromium",
        "shouldPrependErrorPrefix": true,
        "isUtilityWorld": true,
        "frameSeq": seq,
        "customEngines": [],
    });
    let code = WRAPPER_JS
        .replace("SH1FT_OPTIONS", &options.to_string())
        .replace("SH1FT_FLOOR", &floor.to_string());
    format!("(() => {{ const module = {{}};\n{SOURCE}\n;\n{code}\n}})()")
}

async fn evaluate_wrapper(
    page: &Page,
    session: &str,
    unique: &str,
    seq: u32,
    floor: u64,
) -> Result<String, BrowserError> {
    let params = evaluate_params(wrapper(seq, floor), unique);
    let reply = page
        .queued(Some(session), "Runtime.evaluate", params)
        .await?;
    let result = answer(&reply)?;
    result["objectId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| script_error(format!("the wrapper gave no object: {result}")))
}

/// The world is named by its `uniqueContextId`, never its numeric id: after a cross-process
/// navigation a numeric id can name another context, the page's own world included.
fn evaluate_params(expression: String, unique: &str) -> Value {
    json!({
        "expression": expression,
        "uniqueContextId": unique,
        "returnByValue": false,
    })
}

/// The tree of a snapshot in Playwright's `ai` mode, as `ariaSnapshotJSON` gives it
/// (`json`, `iframeRefs`, `iframeDepths`, `baseURI`); `None` while the document has no root.
/// `json` comes as JSON text: a tree has no depth limit, while a value Chromium sends is cut at
/// 300 levels and serde_json reads 128. Every reference it gives goes into the frame's table,
/// whose disconnected elements leave.
pub async fn aria_snapshot_json(
    page: &Page,
    injected: &Injected,
    root: RootSpec,
    depth: Option<u32>,
) -> Result<Option<Value>, BrowserError> {
    const SNAPSHOT: &str = "function(root, body, depth) {
        const injected = this.injected;
        const element =
            root ?? injected.querySelector(injected.parseSelector(body), document, false);
        if (!element) return null;
        const options = depth === null ? { mode: 'ai' } : { mode: 'ai', depth };
        this.sync();
        let snapshot;
        // Numbers given before a throw are settled all the same.
        try { snapshot = injected.ariaSnapshotJSON(element, options); } finally { this.sync(); }
        for (const [ref, info] of injected._lastAriaSnapshotForQuery.info)
            this.refs.set(ref, info.element);
        for (const [ref, element] of this.refs) if (!element.isConnected) this.refs.delete(ref);
        return { ...snapshot, json: JSON.stringify(snapshot.json) };
    }";
    let root = match root {
        RootSpec::Body => json!({"value": null}),
        RootSpec::Element(object) => json!({"objectId": object}),
    };
    let arguments = vec![root, json!({"value": BODY}), json!({"value": depth})];
    let result = call(page, injected, SNAPSHOT, arguments, None).await?;
    let value = result["value"].clone();
    Ok((!value.is_null()).then_some(value))
}

/// `tree` (a snapshot's `json` text) with each child frame's tree under its `iframe` node, as
/// Playwright's server merges them in `ai` mode: the node takes the frame's `baseURI`, and the
/// frame's nodes in place of its text unless the frame is empty. Done in the world, so a tree
/// of any depth stays text on the way.
pub async fn merge_frames(
    page: &Page,
    injected: &Injected,
    tree: &str,
    frames: &[FrameTree],
) -> Result<String, BrowserError> {
    const MERGE: &str = "function(tree, frames) {
        const nodes = JSON.parse(tree);
        const byRef = new Map(frames.map((frame) => [frame.ref, frame]));
        const merge = (node) => {
            if (typeof node === 'string') return;
            if (node.role === 'iframe' && typeof node.ref === 'string') {
                const frame = byRef.get(node.ref);
                if (!frame) return;
                node.baseURI = frame.baseURI;
                const json = JSON.parse(frame.json);
                if (frame.rootsOnly)
                    for (const root of json) if (typeof root !== 'string') delete root.children;
                if (json.length) {
                    delete node.text;
                    node.children = json;
                }
                return;
            }
            (node.children || []).forEach(merge);
        };
        nodes.forEach(merge);
        return JSON.stringify(nodes);
    }";
    let arguments = vec![json!({"value": tree}), json!({"value": frames})];
    let result = call(page, injected, MERGE, arguments, None).await?;
    string(&result)
}

/// A child frame's tree, for `merge_frames`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FrameTree {
    /// The `iframe` node's reference in the parent frame.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The frame's `json`, as text.
    pub json: String,
    #[serde(rename = "baseURI")]
    pub base_uri: Value,
    /// Only the frame's roots, without their children: the iframe sits just above the depth.
    #[serde(rename = "rootsOnly")]
    pub roots_only: bool,
}

/// The YAML of a snapshot's tree (its `json` text, merged from several frames or not).
pub async fn render_yaml(
    page: &Page,
    injected: &Injected,
    tree: &str,
) -> Result<String, BrowserError> {
    const RENDER: &str = "function(tree) { return this.render(JSON.parse(tree)); }";
    let result = call(page, injected, RENDER, vec![json!({"value": tree})], None).await?;
    string(&result)
}

/// The element `selector` names in the frame's document, an object of `scope`; in strict mode,
/// several are `Many`.
pub async fn resolve(
    page: &Page,
    injected: &Injected,
    scope: &Scope,
    selector: &str,
    strict: bool,
) -> Result<Resolved, BrowserError> {
    const RESOLVE: &str = "function(selector, strict) {
        const injected = this.injected;
        const parsed = injected.parseSelector(selector);
        try {
            return injected.querySelector(parsed, document, strict) ?? null;
        } catch (error) {
            const count = strict ? injected.querySelectorAll(parsed, document).length : 0;
            if (count > 1) return JSON.stringify({ count, detail: String(error.message) });
            throw error;
        }
    }";
    let arguments = vec![json!({"value": selector}), json!({"value": strict})];
    let result = call(page, injected, RESOLVE, arguments, Some(scope)).await?;
    if let Some(object) = result["objectId"].as_str() {
        return Ok(Resolved::One(object.to_owned()));
    }
    let Some(many) = result["value"].as_str() else {
        return Ok(Resolved::None);
    };
    let many: Value = serde_json::from_str(many)
        .map_err(|error| script_error(format!("no strict mode count: {error}")))?;
    match (many["count"].as_u64(), many["detail"].as_str()) {
        (Some(count), Some(detail)) => Ok(Resolved::Many {
            count,
            detail: detail.to_owned(),
        }),
        _ => Err(script_error(format!("no strict mode count: {many}"))),
    }
}

/// Playwright's JavaScript locator for a selector (`getByRole('button', { name: 'Save' })`).
pub async fn as_locator(
    page: &Page,
    injected: &Injected,
    selector: &str,
) -> Result<String, BrowserError> {
    const AS_LOCATOR: &str =
        "function(selector) { return this.injected.utils.asLocator('javascript', selector); }";
    let result = call(
        page,
        injected,
        AS_LOCATOR,
        vec![json!({"value": selector})],
        None,
    )
    .await?;
    string(&result)
}

/// Whether the script's parser takes `selector`; else its message.
pub async fn parse_and_check(
    page: &Page,
    injected: &Injected,
    selector: &str,
) -> Result<Result<(), String>, BrowserError> {
    const PARSE: &str = "function(selector) {
        try { this.injected.parseSelector(selector); return null; }
        catch (error) { return String(error.message); }
    }";
    let result = call(
        page,
        injected,
        PARSE,
        vec![json!({"value": selector})],
        None,
    )
    .await?;
    Ok(match result["value"].as_str() {
        Some(message) => Err(message.to_owned()),
        None => Ok(()),
    })
}

/// Playwright's actionability states of `element` (an `objectId` of the instance's world):
/// `visible`, `hidden`, `enabled`, `disabled`, `editable`, `checked`, `unchecked`, `stable`...
/// `Err` names the first state missing, or is `notconnected`.
pub async fn element_states(
    page: &Page,
    injected: &Injected,
    element: &str,
    states: &[&str],
    frame_visible: bool,
) -> Result<Result<(), String>, BrowserError> {
    const STATES: &str = "async function(element, states, frameVisible) {
        const result = await this.injected.checkElementStates(element, states, frameVisible);
        if (result === undefined) return null;
        if (result === 'error:notconnected') return 'notconnected';
        return result.missingState;
    }";
    let arguments = vec![
        json!({"objectId": element}),
        json!({"value": states}),
        json!({"value": frame_visible}),
    ];
    let result = call(page, injected, STATES, arguments, None).await?;
    Ok(match result["value"].as_str() {
        Some(missing) => Err(missing.to_owned()),
        None => Ok(()),
    })
}

/// The element a reference names in the frame's table (its `objectId`, an object of `scope`),
/// while it is connected and still carries that reference.
pub async fn ref_of(
    page: &Page,
    injected: &Injected,
    scope: &Scope,
    reference: &str,
) -> Result<Option<String>, BrowserError> {
    const REF_OF: &str = "function(reference) {
        const element = this.refs.get(reference);
        const carried = element && element.isConnected && element._ariaRef?.ref === reference;
        return carried ? element : null;
    }";
    let arguments = vec![json!({"value": reference})];
    let result = call(page, injected, REF_OF, arguments, Some(scope)).await?;
    Ok(result["objectId"].as_str().map(str::to_owned))
}

/// The highest reference number given in the instance's world, or its floor.
pub async fn highest_ref(page: &Page, injected: &Injected) -> Result<u64, BrowserError> {
    const HIGHEST: &str = "function() { return this.sync(); }";
    let result = call(page, injected, HIGHEST, Vec::new(), None).await?;
    result["value"]
        .as_u64()
        .ok_or_else(|| script_error(format!("no reference number: {result}")))
}

/// `function` called with the wrapper's object as `this`; its result, a `RemoteObject`: an
/// object of `scope` when one is given, else a value. A value's call can still make an object,
/// the exception it throws, released as soon as it is read.
async fn call(
    page: &Page,
    injected: &Injected,
    function: &str,
    arguments: Vec<Value>,
    scope: Option<&Scope>,
) -> Result<Value, BrowserError> {
    let group = scope.map_or(scope::THROWN, |scope| scope.group(&injected.session));
    let params = json!({
        "functionDeclaration": function,
        "objectId": injected.object,
        "arguments": arguments,
        "returnByValue": scope.is_none(),
        "awaitPromise": true,
        "objectGroup": group,
    });
    let reply = page
        .queued(Some(&injected.session), "Runtime.callFunctionOn", params)
        .await?;
    if scope.is_none() && reply.get("exceptionDetails").is_some() {
        scope::release(page.cdp(), &injected.session, scope::THROWN);
    }
    answer(&reply).cloned()
}

/// The `result` of an evaluation, or the exception it threw.
fn answer(reply: &Value) -> Result<&Value, BrowserError> {
    if let Some(details) = reply.get("exceptionDetails") {
        let description = details["exception"]["description"]
            .as_str()
            .or_else(|| details["text"].as_str())
            .unwrap_or("an exception");
        return Err(script_error(description.to_owned()));
    }
    Ok(&reply["result"])
}

fn string(result: &Value) -> Result<String, BrowserError> {
    result["value"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| script_error(format!("no text: {result}")))
}

fn script_error(message: String) -> BrowserError {
    BrowserError::Protocol {
        code: 0,
        message: format!("the injected script failed: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wrapper_names_its_world_by_unique_id() {
        let params = evaluate_params("1".into(), "-4157-77");
        assert_eq!(params["uniqueContextId"], "-4157-77");
        assert!(
            params.get("contextId").is_none(),
            "the two are mutually exclusive"
        );
    }

    #[test]
    fn the_wrapper_fills_only_its_own_code() {
        let wrapper = wrapper(3, 40);
        assert!(wrapper.starts_with("(() => { const module = {};\n"));
        assert!(wrapper.ends_with("\n})()"));
        assert!(wrapper.contains(SOURCE), "the source is left as it is");
        assert!(!wrapper.contains("SH1FT_"), "every placeholder is filled");
        assert!(wrapper.contains("\"frameSeq\":3"));
        assert!(wrapper.contains("lastRef = 40;"));
    }
}
