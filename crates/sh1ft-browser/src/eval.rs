//! `eval`: an agent's JavaScript in the page's main world, as Playwright's `page.evaluate`, its
//! value turned into text in the page. The isolated world would hide the app being tested.

use crate::page::before;
use crate::scope::Scope;
use crate::snapshot;
use crate::target::{self, Element};
use crate::{BrowserError, Page};
use serde_json::{Value, json};
use smol::Timer;
use std::future::Future;
use std::time::{Duration, Instant};

/// The spec's wrapper around the agent's code, on lines of their own so a trailing `// comment`
/// cannot swallow the rest. The source URL names the wrapper's frames in a stack trace.
const HEAD: &str = "async function (element) {\n  const v = (\n";
const TAIL: &str = "\n  );\n  return typeof v === 'function' ? await v(element) : await v;\n}\n\
                    //# sourceURL=sh1ft-eval\n";
const SOURCE_URL: &str = "sh1ft-eval";
/// The lines of `HEAD`: the agent's first line is the wrapper's line 2, counted from 0.
const HEAD_LINES: i64 = 2;

/// Turns any value into text, in the page: JSON where it can, a marker where JSON cannot
/// (`[Circular]`, `<button#save.primary>`, `[Function name]`, `undefined`, a BigInt's digits),
/// two spaces of indent, at most 5,000,000 characters. A property whose getter throws is left
/// out; `toJSON` is read once per value, as `JSON.stringify` does.
const TO_TEXT: &str = r"function (value) {
    const LIMIT = 5000000;
    const DEPTH = 64;
    const cut = {};
    const ancestors = [];
    const parts = [];
    let size = 0;
    const put = (text) => {
        if (size + text.length > LIMIT) {
            parts.push(text.slice(0, LIMIT - size));
            throw cut;
        }
        size += text.length;
        parts.push(text);
    };
    const attempt = (read, fallback) => { try { return read(); } catch { return fallback; } };
    const kind = (v) => attempt(() => Object.prototype.toString.call(v), '');
    const isNode = (v) =>
        attempt(() => typeof v.nodeType === 'number' && typeof v.nodeName === 'string', false);
    const tag = (node) => {
        if (node.nodeType !== 1) return '<' + node.nodeName + '>';
        let text = String(node.localName);
        if (node.id) text += '#' + node.id;
        for (const name of Array.from(node.classList || [])) text += '.' + name;
        return '<' + text + '>';
    };
    const write = (v, indent, fromJSON) => {
        switch (typeof v) {
            case 'string': return put(JSON.stringify(v));
            case 'number': case 'boolean': case 'bigint': case 'symbol': return put(String(v));
            case 'undefined': return put('undefined');
            case 'function': return put('[Function' + (v.name ? ' ' + v.name : '') + ']');
        }
        if (v === null) return put('null');
        if (ancestors.includes(v)) return put('[Circular]');
        const type = kind(v);
        if (type === '[object Window]' || attempt(() => v.window === v, true)) return put('[Window]');
        if (isNode(v)) return put(tag(v));
        if (type === '[object Error]') return put('[' + attempt(() => String(v), 'Error') + ']');
        if (!fromJSON) {
            const json = attempt(() => typeof v.toJSON === 'function' ? v.toJSON() : v, v);
            if (json !== v) return write(json, indent, true);
        }
        const array = Array.isArray(v);
        if (ancestors.length >= DEPTH) return put(array ? '[Array]' : '[Object]');
        const keys = attempt(() => array ? null : Object.keys(v), []);
        const entries = array
            ? Array.from({ length: v.length }, (_, i) => [null, attempt(() => v[i], undefined)])
            : keys.flatMap((key) => attempt(() => [[key, v[key]]], []));
        if (!entries.length) return put(array ? '[]' : '{}');
        const inner = indent + '  ';
        ancestors.push(v);
        try {
            put(array ? '[' : '{');
            entries.forEach(([key, item], i) => {
                put((i ? ',\n' : '\n') + inner + (key === null ? '' : JSON.stringify(key) + ': '));
                write(item, inner, false);
            });
            put('\n' + indent + (array ? ']' : '}'));
        } finally {
            ancestors.pop();
        }
    };
    try {
        write(value, '', false);
    } catch (error) {
        if (error !== cut) throw error;
        parts.push('\n[cut at 5,000,000 characters]');
    }
    return parts.join('');
}";

/// After the timeout, how long a probe of the page's thread waits before the script holding it
/// is stopped.
const PROBE_WAIT: Duration = Duration::from_millis(250);

/// The value of `js` in the main world as text, by `deadline`: in the main frame's default
/// context, or called with `target`'s element in the default context of its frame.
pub(crate) async fn run(
    page: &Page,
    js: &str,
    target: Option<&str>,
    deadline: Instant,
) -> Result<String, BrowserError> {
    page.agents_may_act()?;
    let site = match target {
        None => Site::main(page, deadline).await?,
        Some(target) => Site::element(page, target, deadline).await?,
    };
    let group = site.scope().group(&site.session).to_owned();
    let declaration = format!("{HEAD}{js}{TAIL}");
    let mut params = site.callee(&declaration, site.argument.clone(), false, &group);
    params["awaitPromise"] = json!(true);
    let sent = before(
        deadline,
        async {
            let _slot = page.agent_slot().await?;
            Ok(page
                .cdp()
                .call(Some(&site.session), "Runtime.callFunctionOn", params))
        },
        || "eval".to_owned(),
    )
    .await?;
    let reply = settle(page, &site.session, sent, deadline).await?;
    let value = result(&reply, js)?;
    // The value is read as text by a second call in the same world: a cycle or `window` never
    // crosses the protocol.
    let params = site.callee(TO_TEXT, json!([argument(value)]), true, &group);
    let text = page.queued(Some(&site.session), "Runtime.callFunctionOn", params);
    let reply = settle(page, &site.session, text, deadline).await?;
    let value = result(&reply, js)?;
    value["value"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| BrowserError::Eval(format!("the value could not be read: {value}")))
}

/// Where the code runs: the session, the context or the element called on, the argument.
struct Site {
    session: String,
    callee: Callee,
    /// `[]`, or the element in the main world.
    argument: Value,
    holder: Holder,
}

enum Callee {
    Context(String),
    Object(String),
}

/// What keeps the command's objects alive.
enum Holder {
    Scope(Scope),
    Element(Element),
}

impl Site {
    /// The main frame's default context, waited for while the page has none.
    async fn main(page: &Page, deadline: Instant) -> Result<Site, BrowserError> {
        let events = page.subscribe();
        loop {
            let frame = page.frame(page.main_frame_id());
            if let Some((unique, frame)) = frame.and_then(|f| Some((f.default_unique.clone()?, f)))
            {
                return Ok(Site {
                    session: frame.session,
                    callee: Callee::Context(unique),
                    argument: json!([]),
                    holder: Holder::Scope(page.scope()),
                });
            }
            let next = async { events.recv().await.map_err(|_| BrowserError::Closed) };
            before(deadline, next, || "the page's context".to_owned()).await?;
        }
    }

    /// `target`'s element, handed from the `sh1ft` world to the main world by its backend
    /// node id.
    async fn element(page: &Page, target: &str, deadline: Instant) -> Result<Site, BrowserError> {
        let element = before(deadline, target::element(page, target, deadline), || {
            target.to_owned()
        })
        .await?;
        let session = element.session.clone();
        let frame = page
            .frame(&element.frame_id)
            .filter(|frame| frame.generation == element.injected.generation)
            .ok_or(BrowserError::Navigated)?;
        // Same session and same generation: the numeric id still names this document's context.
        let context = frame.default.ok_or(BrowserError::Navigated)?;
        let read = |method: &'static str, params: Value| {
            let call = page.queued(Some(&session), method, params);
            before(deadline, call, move || method.to_owned())
        };
        let node = read("DOM.describeNode", json!({"objectId": element.object})).await;
        let node = node.map_err(|error| gone(page, &element, error))?;
        let backend = node["node"]["backendNodeId"].clone();
        let group = element.scope.group(&session).to_owned();
        let params = json!({
            "backendNodeId": backend,
            "executionContextId": context,
            "objectGroup": group,
        });
        let resolved = read("DOM.resolveNode", params).await;
        let resolved = resolved.map_err(|error| gone(page, &element, error))?;
        let object = resolved["object"]["objectId"]
            .as_str()
            .map(str::to_owned)
            .ok_or(BrowserError::Navigated)?;
        Ok(Site {
            session,
            callee: Callee::Object(object.clone()),
            argument: json!([{"objectId": object}]),
            holder: Holder::Element(element),
        })
    }

    fn scope(&self) -> &Scope {
        match &self.holder {
            Holder::Scope(scope) => scope,
            Holder::Element(element) => &element.scope,
        }
    }

    /// `Runtime.callFunctionOn`'s parameters for `declaration` on this site.
    fn callee(&self, declaration: &str, arguments: Value, by_value: bool, group: &str) -> Value {
        let mut params = json!({
            "functionDeclaration": declaration,
            "arguments": arguments,
            "returnByValue": by_value,
            "objectGroup": group,
        });
        match &self.callee {
            Callee::Context(unique) => params["uniqueContextId"] = json!(unique),
            Callee::Object(object) => params["objectId"] = json!(object),
        }
        params
    }
}

/// An error of a call on the element: `Navigated` when its document is gone.
fn gone(page: &Page, element: &Element, error: BrowserError) -> BrowserError {
    let error = snapshot::in_document(page, &element.injected, error);
    if snapshot::is_gone(&error) {
        BrowserError::Navigated
    } else {
        error
    }
}

/// The reply of `sent`, or `Timeout("eval")` at `deadline`, the script still holding the
/// page's thread being stopped first.
async fn settle(
    page: &Page,
    session: &str,
    sent: impl Future<Output = Result<Value, BrowserError>>,
    deadline: Instant,
) -> Result<Value, BrowserError> {
    let reply = smol::future::or(async { Some(sent.await) }, async {
        Timer::at(deadline).await;
        None
    })
    .await;
    match reply {
        Some(reply) => reply.map_err(|error| {
            if snapshot::is_gone(&error) {
                BrowserError::Navigated
            } else {
                error
            }
        }),
        None => {
            stop(page, session).await;
            Err(BrowserError::Timeout("eval".to_owned()))
        }
    }
}

/// Stops a script that holds the page's thread (an endless loop), and only then: a probe the
/// thread does not answer in time means it is busy. A promise that never settles leaves the
/// thread free and is left to the page.
async fn stop(page: &Page, session: &str) {
    let probe = page.cdp().call(
        Some(session),
        "Runtime.evaluate",
        json!({"expression": "0", "returnByValue": true}),
    );
    let answered = smol::future::or(
        async {
            let _ = probe.await;
            true
        },
        async {
            Timer::after(PROBE_WAIT).await;
            false
        },
    )
    .await;
    if !answered {
        page.cdp()
            .fire(Some(session), "Runtime.terminateExecution", json!({}));
    }
}

/// The `RemoteObject` of a reply, or the script's exception as `Eval`.
fn result<'a>(reply: &'a Value, js: &str) -> Result<&'a Value, BrowserError> {
    match reply.get("exceptionDetails") {
        Some(details) => Err(BrowserError::Eval(thrown(details, js))),
        None => Ok(&reply["result"]),
    }
}

/// A value as the argument of the next call.
fn argument(value: &Value) -> Value {
    if let Some(object) = value.get("objectId") {
        return json!({"objectId": object});
    }
    if let Some(unserializable) = value.get("unserializableValue") {
        return json!({"unserializableValue": unserializable});
    }
    match value.get("value") {
        Some(plain) => json!({"value": plain}),
        // `undefined`: an argument without a value.
        None => json!({}),
    }
}

/// `<message> (line N)`: the exception's first line (a thrown non-error as its value), and the
/// line of the agent's code it was thrown from, when one is known.
fn thrown(details: &Value, js: &str) -> String {
    let exception = &details["exception"];
    let message = match exception["type"].as_str() {
        Some("object" | "function") => exception["description"]
            .as_str()
            .and_then(|description| description.lines().next())
            .map(str::to_owned),
        _ => exception
            .get("unserializableValue")
            .or_else(|| exception.get("value"))
            .map(|value| {
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned)
            }),
    }
    .or_else(|| details["text"].as_str().map(str::to_owned))
    .unwrap_or_else(|| "an exception".to_owned());
    match line(details, js) {
        Some(line) => format!("{message} (line {line})"),
        None => message,
    }
}

/// The line of `js`, from 1, of the wrapper's topmost frame; for a syntax error, which has no
/// frame, the line Chromium gives.
fn line(details: &Value, js: &str) -> Option<i64> {
    let frames = details["stackTrace"]["callFrames"].as_array();
    let at = match frames {
        Some(frames) => frames
            .iter()
            .find(|frame| frame["url"] == SOURCE_URL)?
            .get("lineNumber")?
            .as_i64()?,
        None => details["lineNumber"].as_i64()?,
    };
    let line = at - HEAD_LINES + 1;
    let lines = i64::try_from(js.lines().count().max(1)).ok()?;
    (1..=lines).contains(&line).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wrapper_is_the_specs_own() {
        let declaration = format!("{HEAD}1 + 2{TAIL}");
        assert!(declaration.starts_with(
            "async function (element) {\n  const v = (\n1 + 2\n  );\n  return typeof v === \
             'function' ? await v(element) : await v;\n}\n"
        ));
        assert_eq!(HEAD.lines().count(), 2);
    }

    /// Chromium 159's exceptions, as `Runtime.callFunctionOn` gives them for the wrapper
    /// (captured in a scratch script).
    #[test]
    fn a_throw_says_its_message_and_line() {
        let error = json!({
            "lineNumber": 4,
            "exception": {"type": "object", "description": "TypeError: Cannot read properties of null (reading 'x')\n    at v (sh1ft-eval:4:7)"},
            "stackTrace": {"callFrames": [
                {"url": "", "lineNumber": 0},
                {"url": "sh1ft-eval", "lineNumber": 3},
            ]},
        });
        assert_eq!(
            thrown(&error, "() => {\n  null.x;\n}"),
            "TypeError: Cannot read properties of null (reading 'x') (line 2)"
        );
        let syntax = json!({
            "lineNumber": 2,
            "exception": {"type": "object", "description": "SyntaxError: Unexpected token '*'"},
        });
        assert_eq!(
            thrown(&syntax, "1 +* 2"),
            "SyntaxError: Unexpected token '*' (line 1)"
        );
        let string = json!({"lineNumber": 0, "exception": {"type": "string", "value": "chaine"}});
        assert_eq!(thrown(&string, "() => { throw 'chaine' }"), "chaine");
        let number = json!({"exception": {"type": "number", "value": 42}});
        assert_eq!(thrown(&number, "x"), "42");
        // Outside the agent's lines (a DOM error has no frame and line 0): no line.
        let dom = json!({"lineNumber": 0, "exception": {"type": "object", "description": "SyntaxError: '[' is not a valid selector."}});
        assert_eq!(
            thrown(&dom, "q('[')"),
            "SyntaxError: '[' is not a valid selector."
        );
    }

    #[test]
    fn a_value_becomes_the_next_calls_argument() {
        assert_eq!(
            argument(&json!({"type": "object", "objectId": "1.2"})),
            json!({"objectId": "1.2"})
        );
        assert_eq!(
            argument(&json!({"type": "bigint", "unserializableValue": "12n"})),
            json!({"unserializableValue": "12n"})
        );
        assert_eq!(
            argument(&json!({"type": "string", "value": "prêt"})),
            json!({"value": "prêt"})
        );
        assert_eq!(argument(&json!({"type": "undefined"})), json!({}));
    }
}
