//! A task's console and request logs: bounded rings the CDP reader appends to, with the
//! navigation marks that say where "since the last navigation" starts.

use crate::Event;
use crate::record::NewCounts;
use serde_json::{Map, Value};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

/// Console entries kept; older ones are dropped and counted.
const CONSOLE_RING: usize = 1_000;
/// Requests kept.
const REQUEST_RING: usize = 500;
/// Navigation marks kept.
const MARK_RING: usize = 500;
/// `ExtraInfo` events waiting for the request they describe.
const EXTRA_WAITING: usize = 500;
/// The characters of a console entry's text.
const TEXT_LIMIT: usize = 2_000;
/// The stack frames an error keeps.
const STACK_FRAMES: usize = 5;
/// The characters of a console URL and a mark's URL.
const CONSOLE_URL_LIMIT: usize = 500;
/// The characters of a request's URL.
const REQUEST_URL_LIMIT: usize = 4_096;
/// The bytes of one request's headers, names and values, each way.
const HEADERS_LIMIT: usize = 16 * 1024;
/// The characters of a stack frame's function name: a page names its functions as it likes.
const FUNCTION_LIMIT: usize = 200;
/// The characters of a request's method and of a response's MIME type, both the page's to
/// choose.
const METHOD_LIMIT: usize = 64;
const MIME_LIMIT: usize = 200;

/// How long after the owner gives the page back a new request is still taken as the owner's.
const OWNER_GRACE: Duration = Duration::from_secs(1);

/// The owner's form posts remembered, so a reload or a history step that sends one again
/// stays hidden: the newest this many URLs.
const OWNER_POSTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
    Info,
    Debug,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleEntry {
    pub at: SystemTime,
    pub level: Level,
    pub text: String,
    /// Where it came from: `url:line:column` (1-based), or the URL alone.
    pub source: Option<String>,
    /// A `Log.entryAdded` whose source is `network`: listed, not counted (its request is).
    pub from_network: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RequestEntry {
    /// Numbered per task, from 1.
    pub n: u64,
    pub request_id: String,
    /// The last session that reported it, the one that holds its body.
    pub session: String,
    pub loader_id: String,
    pub method: String,
    pub url: String,
    /// Chromium's resource type: `Document`, `Fetch`, `Image`...
    pub resource: String,
    pub status: Option<u16>,
    /// Chromium's `errorText` of a failed load.
    pub failure: Option<String>,
    pub canceled: bool,
    /// The bytes received, once finished.
    pub size: Option<u64>,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub request_headers: Vec<(String, String)>,
    pub response_headers: Vec<(String, String)>,
    pub mime: Option<String>,
    /// Started after the latest navigation mark.
    pub after_mark: bool,
    /// Sent while the owner had taken the page (a redirect follows its first hop): its bodies
    /// are never read back for anyone.
    pub owner_control: bool,
    /// Chromium's `hasPostData`: the request carried a body.
    pub has_post_data: bool,
}

impl RequestEntry {
    /// A failed load that is not a cancel, or a status of 400 or more; never Chromium's own
    /// `/favicon.ico`, which a site without one fails on every first load.
    pub fn is_bug(&self) -> bool {
        let failed =
            (self.failure.is_some() && !self.canceled) || self.status.is_some_and(|s| s >= 400);
        failed && !self.is_default_favicon()
    }

    /// The icon Chromium asks for by itself: type `Other`, path `/favicon.ico` (a page's own
    /// `<link rel=icon>` elsewhere still counts).
    fn is_default_favicon(&self) -> bool {
        self.resource == "Other" && url_path(&self.url) == "/favicon.ico"
    }
}

/// The path of an absolute URL, without its query or fragment: `/` when it has none.
fn url_path(url: &str) -> &str {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let rest = &after_scheme[authority..];
    if !rest.starts_with('/') {
        return "/";
    }
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    &rest[..end]
}

/// A navigation of the main frame: the console entries numbered from `at_console` on, and the
/// requests of `loader_id` or started after it, are "since the last navigation".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub at_console: u64,
    pub loader_id: String,
    pub url: String,
}

/// The console as kept: `entries[i]` is the console entry numbered `first + i` since the logs
/// began; `dropped` entries went out of the ring.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleLog {
    pub entries: Vec<ConsoleEntry>,
    pub first: u64,
    pub dropped: u64,
    pub marks: Vec<Mark>,
}

impl ConsoleLog {
    /// The entries since the latest mark, all of them before any.
    pub fn since_mark(&self) -> &[ConsoleEntry] {
        let Some(mark) = self.marks.last() else {
            return &self.entries;
        };
        let skip = usize::try_from(mark.at_console.saturating_sub(self.first))
            .unwrap_or(usize::MAX)
            .min(self.entries.len());
        &self.entries[skip..]
    }
}

/// A request as kept, with whether its headers came from an `ExtraInfo` event: those carry the
/// headers as sent and received, and win.
struct Kept {
    entry: RequestEntry,
    request_extra: bool,
    response_extra: bool,
}

/// An `ExtraInfo` event that came before its request.
enum Extra {
    Request(Vec<(String, String)>),
    Response(Vec<(String, String)>, Option<u16>),
}

#[derive(Default)]
pub(crate) struct Logs {
    main_session: Option<String>,
    console: VecDeque<ConsoleEntry>,
    /// Console entries appended since the logs began: the number of the next one.
    console_total: u64,
    console_dropped: u64,
    requests: VecDeque<Kept>,
    /// The newest entry of each `requestId`.
    by_id: HashMap<String, u64>,
    /// The number of the next request, kept across `end`.
    last_n: u64,
    extras: VecDeque<(String, Extra)>,
    marks: VecDeque<Mark>,
    pub(crate) new: NewCounts,
    /// The owner has taken the page: requests sent now are marked `owner_control`.
    owner_control: bool,
    /// Until when a request still counts as the owner's after the page was given back: a form
    /// sent just before the give-back reaches the log a few milliseconds after it.
    owner_grace: Option<Instant>,
    /// The URLs of the documents the owner sent a body to: a `reload`, `go-back` or
    /// `go-forward` sends that body again, whoever asks for it.
    owner_posts: VecDeque<String>,
}

impl Logs {
    /// The owner takes the page (`true`) or gives it back (`false`).
    pub(crate) fn set_owner_control(&mut self, owner: bool) {
        if self.owner_control && !owner {
            self.owner_grace = Some(Instant::now() + OWNER_GRACE);
        }
        self.owner_control = owner;
    }

    /// A new page starts shared, with no grace left from a browser that crashed under the
    /// owner's control.
    pub(crate) fn reset_owner_control(&mut self) {
        self.owner_control = false;
        self.owner_grace = None;
    }

    fn owner_sends(&self) -> bool {
        self.owner_control || self.owner_grace.is_some_and(|until| Instant::now() < until)
    }

    pub(crate) fn set_main_session(&mut self, session: &str) {
        self.main_session = Some(session.to_owned());
    }

    /// Whether a browser writes to them: from its start to its end.
    pub(crate) fn live(&self) -> bool {
        self.main_session.is_some()
    }

    pub(crate) fn observe(&mut self, event: &Event) {
        let session = event.session.as_deref().unwrap_or_default();
        let p = &event.params;
        match event.method.as_str() {
            "Runtime.consoleAPICalled" => self.console_called(p),
            "Runtime.exceptionThrown" => self.exception(p),
            "Log.entryAdded" => self.log_entry(p),
            "Page.frameNavigated" => self.navigated(session, p),
            "Network.requestWillBeSent" => self.request_sent(session, p),
            "Network.requestWillBeSentExtraInfo" => {
                self.extra(p, Extra::Request(headers(&p["headers"])));
            }
            "Network.responseReceived" => self.response(session, p),
            "Network.responseReceivedExtraInfo" => {
                let status = status(&p["statusCode"]);
                self.extra(p, Extra::Response(headers(&p["headers"]), status));
            }
            "Network.loadingFinished" => self.update(session, p, |entry| {
                entry.size = p["encodedDataLength"].as_f64().map(bytes);
                entry.ended = Some(Instant::now());
            }),
            "Network.loadingFailed" => self.update(session, p, |entry| {
                entry.failure = Some(p["errorText"].as_str().unwrap_or_default().to_owned());
                entry.canceled = p["canceled"].as_bool().unwrap_or(false);
                entry.ended = Some(Instant::now());
            }),
            _ => {}
        }
    }

    /// The browser's end: logs and marks go, the request numbers go on.
    pub(crate) fn end(&mut self) {
        let Logs { last_n, new, .. } = std::mem::take(self);
        self.last_n = last_n;
        self.new = new;
    }

    /// `console --clear`: the entries numbered below `upto` go; the marks stay.
    pub(crate) fn clear_console(&mut self, upto: u64) {
        let first = self.console_total - self.console.len() as u64;
        let read = usize::try_from(upto.saturating_sub(first)).unwrap_or(usize::MAX);
        self.console.drain(..read.min(self.console.len()));
        self.console_dropped = 0;
    }

    /// `requests --clear`: the ended requests up to number `last` go. One still in flight
    /// stays, so that a later failure is listed and counted.
    pub(crate) fn clear_requests(&mut self, last: u64) {
        self.requests
            .retain(|kept| kept.entry.n > last || kept.entry.ended.is_none());
        let requests = &self.requests;
        self.by_id.retain(|_, n| position(requests, *n).is_some());
    }

    pub(crate) fn console(&self) -> ConsoleLog {
        ConsoleLog {
            entries: self.console.iter().cloned().collect(),
            first: self.console_total - self.console.len() as u64,
            dropped: self.console_dropped,
            marks: self.marks.iter().cloned().collect(),
        }
    }

    /// The requests since the latest mark (`all`: every one kept), oldest first.
    pub(crate) fn requests(&self, all: bool) -> Vec<RequestEntry> {
        self.since_mark(all).cloned().collect()
    }

    fn since_mark(&self, all: bool) -> impl Iterator<Item = &RequestEntry> {
        let loader = self.marks.back().map(|mark| mark.loader_id.as_str());
        self.requests
            .iter()
            .map(|kept| &kept.entry)
            .filter(move |entry| {
                all || entry.after_mark || Some(entry.loader_id.as_str()) == loader
            })
    }

    pub(crate) fn request_entry(&self, n: u64) -> Option<RequestEntry> {
        let index = position(&self.requests, n)?;
        self.requests.get(index).map(|kept| kept.entry.clone())
    }

    /// The numbers of the first and the last request kept.
    pub(crate) fn kept_range(&self) -> Option<(u64, u64)> {
        Some((
            self.requests.front()?.entry.n,
            self.requests.back()?.entry.n,
        ))
    }

    pub(crate) fn bug_requests(&self) -> Vec<RequestEntry> {
        self.since_mark(false)
            .filter(|entry| entry.is_bug())
            .cloned()
            .collect()
    }

    /// Errors (uncaught exceptions included) and failed requests since the latest mark.
    pub(crate) fn page_bugs(&self) -> u32 {
        let first = self.console_total - self.console.len() as u64;
        let from = self
            .marks
            .back()
            .map_or(first, |mark| mark.at_console.max(first));
        let skip = usize::try_from(from - first).unwrap_or(usize::MAX);
        let errors = self
            .console
            .iter()
            .skip(skip)
            .filter(|entry| entry.level == Level::Error && !entry.from_network)
            .count();
        let failed = self
            .since_mark(false)
            .filter(|entry| entry.is_bug())
            .count();
        u32::try_from(errors + failed).unwrap_or(u32::MAX)
    }

    fn push_console(&mut self, entry: ConsoleEntry) {
        if !entry.from_network {
            match entry.level {
                Level::Error => self.new.console_errors += 1,
                Level::Warning => self.new.console_warnings += 1,
                Level::Info | Level::Debug => {}
            }
        }
        self.push_console_uncounted(entry);
    }

    fn push_console_uncounted(&mut self, entry: ConsoleEntry) {
        if self.console.len() == CONSOLE_RING {
            self.console.pop_front();
            self.console_dropped += 1;
        }
        self.console.push_back(entry);
        self.console_total += 1;
    }

    fn console_called(&mut self, p: &Value) {
        let level = console_level(p["type"].as_str().unwrap_or_default());
        let args = p["args"].as_array().map(Vec::as_slice).unwrap_or_default();
        let text = args.iter().map(describe).collect::<Vec<_>>().join(" ");
        let frames = p["stackTrace"]["callFrames"].as_array();
        let stack = if level == Level::Error { frames } else { None };
        self.push_console(ConsoleEntry {
            at: SystemTime::now(),
            level,
            text: with_stack(&text, stack),
            source: frames.and_then(|f| f.first()).map(frame_source),
            from_network: false,
        });
    }

    fn exception(&mut self, p: &Value) {
        let details = &p["exceptionDetails"];
        let exception = &details["exception"];
        let what = exception["description"]
            .as_str()
            .and_then(|d| d.lines().next())
            .map(str::to_owned)
            .or_else(|| (!exception.is_null()).then(|| describe(exception)));
        let uncaught = details["text"].as_str().unwrap_or("Uncaught");
        let text = match what {
            Some(what) => format!("{uncaught} {what}"),
            None => uncaught.to_owned(),
        };
        let frames = details["stackTrace"]["callFrames"].as_array();
        let source = frames
            .and_then(|f| f.first())
            .map(frame_source)
            .or_else(|| {
                location(
                    &details["url"],
                    &details["lineNumber"],
                    &details["columnNumber"],
                )
            });
        self.new.exceptions += 1;
        self.push_console_uncounted(ConsoleEntry {
            at: SystemTime::now(),
            level: Level::Error,
            text: with_stack(&text, frames),
            source,
            from_network: false,
        });
    }

    fn log_entry(&mut self, p: &Value) {
        let entry = &p["entry"];
        let frames = entry["stackTrace"]["callFrames"].as_array();
        let level = log_level(entry["level"].as_str().unwrap_or_default());
        let stack = if level == Level::Error { frames } else { None };
        let text = entry["text"].as_str().unwrap_or_default();
        self.push_console(ConsoleEntry {
            at: SystemTime::now(),
            level,
            text: with_stack(text, stack),
            source: location(&entry["url"], &entry["lineNumber"], &Value::Null),
            from_network: entry["source"] == "network",
        });
    }

    /// The main frame's commit on the page's session is the mark; requests started before it
    /// are no longer "after the mark".
    fn navigated(&mut self, session: &str, p: &Value) {
        let frame = &p["frame"];
        if self.main_session.as_deref() != Some(session) || !frame["parentId"].is_null() {
            return;
        }
        if self.marks.len() == MARK_RING {
            self.marks.pop_front();
        }
        self.marks.push_back(Mark {
            at_console: self.console_total,
            loader_id: frame["loaderId"].as_str().unwrap_or_default().to_owned(),
            url: cut(frame["url"].as_str().unwrap_or_default(), CONSOLE_URL_LIMIT),
        });
        for kept in &mut self.requests {
            kept.entry.after_mark = false;
        }
    }

    fn request_sent(&mut self, session: &str, p: &Value) {
        let Some(id) = p["requestId"].as_str() else {
            return;
        };
        let request = &p["request"];
        let url = request["url"].as_str().unwrap_or_default();
        let resource = p["type"].as_str().unwrap_or("Other");
        if left_out(url, resource) {
            self.extras.retain(|(waiting, _)| waiting != id);
            return;
        }
        let has_post_data = request["hasPostData"].as_bool().unwrap_or(false);
        let form = resource == "Document" && has_post_data;
        let kept_url = cut(url, REQUEST_URL_LIMIT);
        let mut owner_control =
            self.owner_sends() || (form && self.owner_posts.contains(&kept_url));
        if !p["redirectResponse"].is_null()
            && let Some(hop) = self.kept_mut(p)
        {
            owner_control |= hop.entry.owner_control;
            // The hop's `responseReceivedExtraInfo` usually came first: its headers win.
            let (was, extra) = (hop.entry.is_bug(), hop.response_extra);
            hop.entry.session = session.to_owned();
            responded(&mut hop.entry, &p["redirectResponse"], extra);
            hop.entry.ended = Some(Instant::now());
            let is = hop.entry.is_bug();
            self.counted(Some(was), is);
        }
        self.last_n += 1;
        let mut kept = Kept {
            entry: RequestEntry {
                n: self.last_n,
                request_id: id.to_owned(),
                session: session.to_owned(),
                loader_id: p["loaderId"].as_str().unwrap_or_default().to_owned(),
                method: cut(request["method"].as_str().unwrap_or_default(), METHOD_LIMIT),
                url: kept_url.clone(),
                resource: resource.to_owned(),
                status: None,
                failure: None,
                canceled: false,
                size: None,
                started: Instant::now(),
                ended: None,
                request_headers: headers(&request["headers"]),
                response_headers: Vec::new(),
                mime: None,
                after_mark: true,
                owner_control,
                has_post_data,
            },
            request_extra: false,
            response_extra: false,
        };
        while let Some(at) = self.extras.iter().position(|(waiting, _)| waiting == id) {
            if let Some((_, extra)) = self.extras.remove(at) {
                apply(&mut kept, extra);
            }
        }
        if self.requests.len() == REQUEST_RING
            && let Some(old) = self.requests.pop_front()
            && self.by_id.get(&old.entry.request_id) == Some(&old.entry.n)
        {
            self.by_id.remove(&old.entry.request_id);
        }
        if form && kept.entry.owner_control && !self.owner_posts.contains(&kept_url) {
            if self.owner_posts.len() == OWNER_POSTS {
                self.owner_posts.pop_front();
            }
            self.owner_posts.push_back(kept_url);
        }
        self.by_id.insert(id.to_owned(), self.last_n);
        self.counted(None, kept.entry.is_bug());
        self.requests.push_back(kept);
    }

    fn response(&mut self, session: &str, p: &Value) {
        let resource = p["type"].as_str().map(str::to_owned);
        let Some(kept) = self.kept_mut(p) else {
            return;
        };
        let extra = kept.response_extra;
        let was = kept.entry.is_bug();
        kept.entry.session = session.to_owned();
        if let Some(resource) = resource {
            kept.entry.resource = resource;
        }
        responded(&mut kept.entry, &p["response"], extra);
        let is = kept.entry.is_bug();
        self.counted(Some(was), is);
    }

    fn extra(&mut self, p: &Value, extra: Extra) {
        let Some(id) = p["requestId"].as_str() else {
            return;
        };
        match self.kept_mut(p) {
            Some(kept) => {
                let was = kept.entry.is_bug();
                apply(kept, extra);
                let is = kept.entry.is_bug();
                self.counted(Some(was), is);
            }
            None => {
                if self.extras.len() == EXTRA_WAITING {
                    self.extras.pop_front();
                }
                self.extras.push_back((id.to_owned(), extra));
            }
        }
    }

    /// Applies `change` to the newest entry of the event's `requestId`, counting it as a failed
    /// request when it just became one.
    fn update(&mut self, session: &str, p: &Value, change: impl FnOnce(&mut RequestEntry)) {
        let Some(kept) = self.kept_mut(p) else {
            return;
        };
        let was = kept.entry.is_bug();
        kept.entry.session = session.to_owned();
        change(&mut kept.entry);
        let is = kept.entry.is_bug();
        self.counted(Some(was), is);
    }

    /// Counts a failed request once, when it becomes one.
    fn counted(&mut self, was: Option<bool>, is: bool) {
        if is && was != Some(true) {
            self.new.failed_requests += 1;
        }
    }

    fn kept_mut(&mut self, p: &Value) -> Option<&mut Kept> {
        let n = *self.by_id.get(p["requestId"].as_str()?)?;
        let index = position(&self.requests, n)?;
        self.requests.get_mut(index)
    }
}

/// Where request `n` is: the numbers rise, with gaps after a `--clear`.
fn position(requests: &VecDeque<Kept>, n: u64) -> Option<usize> {
    requests.binary_search_by_key(&n, |kept| kept.entry.n).ok()
}

/// Spec "Console": `error` and `assert` are errors, `warning` a warning, `debug` debug, any
/// other console type info.
pub(crate) fn console_level(kind: &str) -> Level {
    match kind {
        "error" | "assert" => Level::Error,
        "warning" => Level::Warning,
        "debug" => Level::Debug,
        _ => Level::Info,
    }
}

/// `Log` levels map by name, `verbose` to debug.
pub(crate) fn log_level(level: &str) -> Level {
    match level {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "verbose" => Level::Debug,
        _ => Level::Info,
    }
}

/// `data:` and `blob:` URLs and WebSockets are not kept.
fn left_out(url: &str, resource: &str) -> bool {
    ["data:", "blob:", "ws:", "wss:"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
        || resource == "WebSocket"
}

fn apply(kept: &mut Kept, extra: Extra) {
    match extra {
        Extra::Request(headers) => {
            kept.entry.request_headers = headers;
            kept.request_extra = true;
        }
        Extra::Response(headers, status) => {
            kept.entry.response_headers = headers;
            kept.entry.status = kept.entry.status.or(status);
            kept.response_extra = true;
        }
    }
}

/// A `Network.Response`'s status, MIME type and, unless an `ExtraInfo` event gave them,
/// headers.
fn responded(entry: &mut RequestEntry, response: &Value, extra_headers: bool) {
    entry.status = status(&response["status"]).or(entry.status);
    entry.mime = response["mimeType"]
        .as_str()
        .map(|mime| cut(mime, MIME_LIMIT));
    if !extra_headers {
        entry.response_headers = headers(&response["headers"]);
    }
}

fn status(value: &Value) -> Option<u16> {
    value.as_f64().and_then(|s| {
        let s = s as i64;
        u16::try_from(s).ok()
    })
}

fn bytes(value: f64) -> u64 {
    if value > 0.0 { value as u64 } else { 0 }
}

/// The headers in the order Chromium gave them, cut once `HEADERS_LIMIT` bytes are reached.
fn headers(value: &Value) -> Vec<(String, String)> {
    let empty = Map::new();
    let mut total = 0;
    let mut kept = Vec::new();
    for (name, value) in value.as_object().unwrap_or(&empty) {
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        total += name.len() + value.len();
        if total > HEADERS_LIMIT {
            break;
        }
        kept.push((name.clone(), value));
    }
    kept
}

/// A remote object as Chromium describes it: a string as is, else its description, its value
/// or its type.
fn describe(object: &Value) -> String {
    if let Some(text) = object["value"]
        .as_str()
        .filter(|_| object["type"] == "string")
    {
        return text.to_owned();
    }
    for key in ["unserializableValue", "description"] {
        if let Some(text) = object[key].as_str() {
            return text.to_owned();
        }
    }
    match &object["value"] {
        Value::Null if object.get("value").is_none() => {
            object["type"].as_str().unwrap_or("undefined").to_owned()
        }
        value => value.to_string(),
    }
}

/// `text` cut at `TEXT_LIMIT` characters, then the first `STACK_FRAMES` frames, one a line.
fn with_stack(text: &str, frames: Option<&Vec<Value>>) -> String {
    let mut out = cut(text, TEXT_LIMIT);
    for frame in frames.into_iter().flatten().take(STACK_FRAMES) {
        let name = frame["functionName"].as_str().filter(|n| !n.is_empty());
        out.push_str("\n    at ");
        out.push_str(&cut(name.unwrap_or("<anonymous>"), FUNCTION_LIMIT));
        out.push_str(" (");
        out.push_str(&frame_source(frame));
        out.push(')');
    }
    out
}

fn frame_source(frame: &Value) -> String {
    location(&frame["url"], &frame["lineNumber"], &frame["columnNumber"]).unwrap_or_default()
}

/// `url:line:column`, 1-based as browsers print them, the URL cut at 500 characters.
fn location(url: &Value, line: &Value, column: &Value) -> Option<String> {
    let url = cut(url.as_str().filter(|u| !u.is_empty())?, CONSOLE_URL_LIMIT);
    Some(match (line.as_u64(), column.as_u64()) {
        (Some(line), Some(column)) => format!("{url}:{}:{}", line + 1, column + 1),
        (Some(line), None) => format!("{url}:{}", line + 1),
        _ => url,
    })
}

/// The first `limit` characters of `text`.
pub(crate) fn cut(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => text[..end].to_owned(),
        None => text.to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const PAGE: &str = "P";

    pub(crate) fn event(session: &str, method: &str, params: Value) -> Event {
        Event {
            session: Some(session.to_owned()),
            method: method.to_owned(),
            params,
        }
    }

    pub(crate) fn logs() -> Logs {
        let mut logs = Logs::default();
        logs.set_main_session(PAGE);
        logs
    }

    pub(crate) fn console(logs: &mut Logs, kind: &str, text: &str) {
        logs.observe(&event(
            PAGE,
            "Runtime.consoleAPICalled",
            json!({"type": kind, "args": [{"type": "string", "value": text}]}),
        ));
    }

    pub(crate) fn sent(logs: &mut Logs, id: &str, loader: &str, url: &str, kind: &str) {
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": id, "loaderId": loader, "type": kind,
                "request": {"url": url, "method": "GET", "headers": {"Accept": "*/*"}}}),
        ));
    }

    pub(crate) fn navigated(logs: &mut Logs, loader: &str, url: &str) {
        logs.observe(&event(
            PAGE,
            "Page.frameNavigated",
            json!({"frame": {"id": "T", "loaderId": loader, "url": url}}),
        ));
    }

    pub(crate) fn urls(entries: &[RequestEntry]) -> Vec<&str> {
        entries.iter().map(|r| r.url.as_str()).collect()
    }

    #[test]
    fn levels_map_as_the_spec_says() {
        let console = [
            ("error", Level::Error),
            ("assert", Level::Error),
            ("warning", Level::Warning),
            ("debug", Level::Debug),
            ("log", Level::Info),
            ("info", Level::Info),
            ("dir", Level::Info),
            ("table", Level::Info),
            ("trace", Level::Info),
            ("clear", Level::Info),
        ];
        for (kind, level) in console {
            assert_eq!(console_level(kind), level, "console {kind}");
        }
        let log = [
            ("error", Level::Error),
            ("warning", Level::Warning),
            ("info", Level::Info),
            ("verbose", Level::Debug),
        ];
        for (name, level) in log {
            assert_eq!(log_level(name), level, "Log {name}");
        }
        let mut logs = logs();
        logs.observe(&event(
            PAGE,
            "Runtime.exceptionThrown",
            json!({"exceptionDetails": {"text": "Uncaught",
                "exception": {"type": "object", "description": "TypeError: rooms is undefined\n    at x"}}}),
        ));
        let kept = logs.console();
        assert_eq!(kept.entries[0].level, Level::Error);
        assert_eq!(
            kept.entries[0].text,
            "Uncaught TypeError: rooms is undefined"
        );
    }

    #[test]
    fn the_console_ring_drops_and_counts() {
        let mut logs = logs();
        for i in 0..1_005 {
            console(&mut logs, "log", &format!("Brumelonde {i}"));
        }
        let kept = logs.console();
        assert_eq!(kept.entries.len(), 1_000);
        assert_eq!(kept.dropped, 5);
        assert_eq!(kept.first, 5);
        assert_eq!(kept.entries[0].text, "Brumelonde 5");
    }

    #[test]
    fn long_text_and_stacks_are_cut() {
        let mut logs = logs();
        let frame = |i: u64| {
            json!({"functionName": format!("f{i}"), "url": format!("http://127.0.0.1/{}", "a".repeat(600)),
                "lineNumber": i, "columnNumber": 4})
        };
        let frames: Vec<Value> = (0..8).map(frame).collect();
        logs.observe(&event(
            PAGE,
            "Runtime.consoleAPICalled",
            json!({"type": "error", "args": [{"type": "string", "value": "é".repeat(2_500)}],
                "stackTrace": {"callFrames": frames}}),
        ));
        let entry = logs.console().entries.remove(0);
        let mut lines = entry.text.lines();
        assert_eq!(lines.next().map(|l| l.chars().count()), Some(2_000));
        let stack: Vec<&str> = lines.collect();
        assert_eq!(stack.len(), 5);
        let url = format!("http://127.0.0.1/{}", "a".repeat(600));
        let cut_url: String = url.chars().take(500).collect();
        assert_eq!(stack[0], format!("    at f0 ({cut_url}:1:5)"));
        assert_eq!(entry.source, Some(format!("{cut_url}:1:5")));
    }

    #[test]
    fn a_redirect_is_a_request_of_its_own() {
        let mut logs = logs();
        sent(&mut logs, "1", "L", "http://127.0.0.1/redirect", "Document");
        // The 302's ExtraInfo comes before the redirect's request, with the cookie.
        logs.observe(&event(
            PAGE,
            "Network.responseReceivedExtraInfo",
            json!({"requestId": "1", "statusCode": 302,
                "headers": {"Location": "/title.html", "Set-Cookie": "session=abc"}}),
        ));
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": "1", "loaderId": "L", "type": "Document",
                "request": {"url": "http://127.0.0.1/title.html", "method": "GET", "headers": {}},
                "redirectResponse": {"status": 302, "headers": {"Location": "/title.html"},
                    "mimeType": "text/html"}}),
        ));
        logs.observe(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": "1", "type": "Document",
                "response": {"status": 200, "headers": {}, "mimeType": "text/html"}}),
        ));
        let requests = logs.requests(true);
        assert_eq!(
            urls(&requests),
            ["http://127.0.0.1/redirect", "http://127.0.0.1/title.html"]
        );
        assert_eq!(requests[0].n, 1);
        assert_eq!(requests[0].status, Some(302));
        assert!(requests[0].ended.is_some());
        assert_eq!(
            requests[0].response_headers,
            [
                ("Location".to_owned(), "/title.html".to_owned()),
                ("Set-Cookie".to_owned(), "session=abc".to_owned())
            ]
        );
        assert!(
            requests[1].response_headers.is_empty(),
            "not the next hop's"
        );
        assert_eq!(requests[1].n, 2);
        assert_eq!(requests[1].status, Some(200));
    }

    #[test]
    fn marks_are_a_ring_of_500() {
        let mut logs = logs();
        console(&mut logs, "log", "Brumelonde");
        for i in 0..1_000 {
            navigated(
                &mut logs,
                &format!("L{i}"),
                &format!("http://127.0.0.1/{i}"),
            );
        }
        let kept = logs.console();
        assert_eq!(kept.marks.len(), 500);
        assert_eq!(kept.marks[0].loader_id, "L500");
        assert_eq!(kept.marks[499].url, "http://127.0.0.1/999");
        assert_eq!(kept.marks[499].at_console, 1);
        assert_eq!(kept.entries.len(), 1, "the console ring is its own");
        assert!(kept.since_mark().is_empty());
        // An iframe's commit, or another session's, is no mark.
        logs.observe(&event(
            PAGE,
            "Page.frameNavigated",
            json!({"frame": {"id": "F", "parentId": "T", "loaderId": "X", "url": "http://x/"}}),
        ));
        logs.observe(&event(
            "I",
            "Page.frameNavigated",
            json!({"frame": {"id": "F", "loaderId": "Y", "url": "http://y/"}}),
        ));
        assert_eq!(logs.console().marks[499].loader_id, "L999");
    }

    #[test]
    fn extra_info_headers_win() {
        let mut logs = logs();
        // The request's ExtraInfo may come before the request itself.
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSentExtraInfo",
            json!({"requestId": "1", "headers": {"Cookie": "chambre=12"}}),
        ));
        sent(&mut logs, "1", "L", "http://127.0.0.1/api", "Fetch");
        logs.observe(&event(
            PAGE,
            "Network.responseReceivedExtraInfo",
            json!({"requestId": "1", "statusCode": 200,
                "headers": {"Set-Cookie": "session=abc", "Content-Type": "application/json"}}),
        ));
        logs.observe(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": "1", "type": "Fetch", "response": {"status": 200,
                "headers": {"Content-Type": "application/json"}, "mimeType": "application/json"}}),
        ));
        let entry = logs.request_entry(1).expect("kept");
        assert_eq!(
            entry.request_headers,
            [("Cookie".to_owned(), "chambre=12".to_owned())]
        );
        assert!(
            entry
                .response_headers
                .contains(&("Set-Cookie".to_owned(), "session=abc".to_owned()))
        );
        assert_eq!(entry.mime.as_deref(), Some("application/json"));
    }

    #[test]
    fn headers_are_cut_at_16_kb() {
        let big: Map<String, Value> = (0..20)
            .map(|i| (format!("X-{i:02}"), json!("v".repeat(1_000))))
            .collect();
        let kept = headers(&Value::Object(big));
        let total: usize = kept.iter().map(|(n, v)| n.len() + v.len()).sum();
        assert_eq!(kept.len(), 16);
        assert!(total <= HEADERS_LIMIT);
    }

    #[test]
    fn data_and_websocket_requests_are_left_out() {
        let mut logs = logs();
        sent(&mut logs, "1", "L", "data:image/png;base64,AAAA", "Image");
        sent(&mut logs, "2", "L", "blob:http://127.0.0.1/9f1c", "Fetch");
        sent(&mut logs, "3", "L", "ws://127.0.0.1/live", "WebSocket");
        sent(&mut logs, "4", "L", "http://127.0.0.1/live", "WebSocket");
        sent(&mut logs, "5", "L", "http://127.0.0.1/app.js", "Script");
        let requests = logs.requests(true);
        assert_eq!(urls(&requests), ["http://127.0.0.1/app.js"]);
        assert_eq!(requests[0].n, 1, "numbers skip nothing");
    }

    #[test]
    fn since_the_mark_keeps_the_document_request() {
        let mut logs = logs();
        sent(&mut logs, "1", "OLD", "http://127.0.0.1/old.js", "Script");
        sent(
            &mut logs,
            "2",
            "NEW",
            "http://127.0.0.1/title.html",
            "Document",
        );
        navigated(&mut logs, "NEW", "http://127.0.0.1/title.html");
        sent(&mut logs, "3", "NEW", "http://127.0.0.1/app.js", "Script");
        // An iframe's document: its own loader, after the mark.
        sent(
            &mut logs,
            "4",
            "FRAME",
            "http://localhost/frame.html",
            "Document",
        );
        assert_eq!(
            urls(&logs.requests(false)),
            [
                "http://127.0.0.1/title.html",
                "http://127.0.0.1/app.js",
                "http://localhost/frame.html"
            ]
        );
        assert_eq!(logs.requests(true).len(), 4);
    }

    #[test]
    fn the_request_ring_keeps_500_and_their_range() {
        let mut logs = logs();
        for i in 0..505 {
            sent(
                &mut logs,
                &i.to_string(),
                "L",
                &format!("http://127.0.0.1/{i}"),
                "Fetch",
            );
        }
        assert_eq!(logs.kept_range(), Some((6, 505)));
        assert!(logs.request_entry(5).is_none());
        assert_eq!(
            logs.request_entry(6).map(|r| r.request_id),
            Some("5".to_owned())
        );
        // An event of a request gone from the ring changes nothing.
        logs.observe(&event(
            PAGE,
            "Network.loadingFailed",
            json!({"requestId": "0", "errorText": "net::ERR_FAILED", "canceled": false}),
        ));
        assert_eq!(logs.new.failed_requests, 0);
    }

    #[test]
    fn the_end_empties_the_logs_and_keeps_numbering() {
        let mut logs = logs();
        console(&mut logs, "log", "Brumelonde");
        sent(&mut logs, "1", "L", "http://127.0.0.1/a", "Fetch");
        navigated(&mut logs, "L", "http://127.0.0.1/");
        logs.end();
        assert!(logs.console().entries.is_empty());
        assert!(logs.console().marks.is_empty());
        assert!(logs.requests(true).is_empty());
        sent(&mut logs, "1", "L", "http://127.0.0.1/b", "Fetch");
        assert_eq!(logs.kept_range(), Some((2, 2)));
    }

    /// A hostile page names a function or a method with megabytes: what is kept stays bounded.
    #[test]
    fn page_chosen_names_are_cut() {
        let mut logs = logs();
        let huge = "x".repeat(1_000_000);
        let frames: Vec<Value> = (0..5)
            .map(|_| {
                json!({"functionName": huge, "url": "http://127.0.0.1/a.js",
                "lineNumber": 0, "columnNumber": 0})
            })
            .collect();
        logs.observe(&event(
            PAGE,
            "Runtime.consoleAPICalled",
            json!({"type": "error", "args": [{"type": "string", "value": "Brumelonde"}],
                "stackTrace": {"callFrames": frames}}),
        ));
        let text = logs.console().entries.remove(0).text;
        assert!(text.len() < 2_000, "{} bytes", text.len());
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": "1", "loaderId": "L", "type": "Fetch",
                "request": {"url": "http://127.0.0.1/api", "method": huge, "headers": {}}}),
        ));
        logs.observe(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": "1", "type": "Fetch",
                "response": {"status": 200, "headers": {}, "mimeType": huge}}),
        ));
        let entry = logs.request_entry(1).expect("kept");
        assert_eq!(entry.method.len(), METHOD_LIMIT);
        assert_eq!(entry.mime.map(|m| m.len()), Some(MIME_LIMIT));
    }

    fn status_of(logs: &mut Logs, id: &str, kind: &str, status: u16) {
        logs.observe(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": id, "type": kind,
                "response": {"status": status, "headers": {}, "mimeType": "text/html"}}),
        ));
    }

    #[test]
    fn chromiums_own_favicon_is_no_bug() {
        let mut logs = logs();
        sent(
            &mut logs,
            "1",
            "L",
            "http://127.0.0.1:3000/favicon.ico",
            "Other",
        );
        status_of(&mut logs, "1", "Other", 404);
        sent(
            &mut logs,
            "2",
            "L",
            "http://127.0.0.1:3000/favicon.ico?v=2",
            "Other",
        );
        status_of(&mut logs, "2", "Other", 404);
        assert_eq!(logs.new.failed_requests, 0);
        assert!(logs.bug_requests().is_empty());
        assert_eq!(logs.requests(true).len(), 2, "still listed");
        // The page's own icon elsewhere, or a fetch of that path, still counts.
        sent(
            &mut logs,
            "3",
            "L",
            "http://127.0.0.1:3000/icons/favicon.ico",
            "Other",
        );
        status_of(&mut logs, "3", "Other", 404);
        sent(
            &mut logs,
            "4",
            "L",
            "http://127.0.0.1:3000/favicon.ico",
            "Fetch",
        );
        status_of(&mut logs, "4", "Fetch", 404);
        assert_eq!(logs.new.failed_requests, 2);
    }

    #[test]
    fn a_url_path_leaves_its_query_and_fragment() {
        assert_eq!(url_path("http://h:1/favicon.ico?v=1#x"), "/favicon.ico");
        assert_eq!(url_path("https://h"), "/");
        assert_eq!(url_path("https://h?q"), "/");
        assert_eq!(url_path("https://h?next=/favicon.ico"), "/");
        assert_eq!(url_path("https://h/a/b"), "/a/b");
    }

    #[test]
    fn requests_sent_under_the_owners_control_are_marked() {
        let mut logs = logs();
        sent(&mut logs, "1", "L", "http://127.0.0.1/before", "Fetch");
        logs.set_owner_control(true);
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": "2", "loaderId": "L", "type": "Document",
                "request": {"url": "http://127.0.0.1/login", "method": "POST",
                    "headers": {}, "hasPostData": true}}),
        ));
        logs.set_owner_control(false);
        // The login's redirect follows its first hop, even past the grace.
        logs.owner_grace = None;
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": "2", "loaderId": "L", "type": "Document",
                "request": {"url": "http://127.0.0.1/home", "method": "GET", "headers": {}},
                "redirectResponse": {"status": 302, "headers": {}, "mimeType": "text/html"}}),
        ));
        sent(&mut logs, "3", "L", "http://127.0.0.1/after", "Fetch");
        let marked: Vec<(bool, bool)> = logs
            .requests(true)
            .iter()
            .map(|r| (r.owner_control, r.has_post_data))
            .collect();
        assert_eq!(
            marked,
            [(false, false), (true, true), (true, false), (false, false)]
        );
    }

    fn form(logs: &mut Logs, id: &str, url: &str, post: bool) {
        logs.observe(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": id, "loaderId": id, "type": "Document",
                "request": {"url": url, "method": if post { "POST" } else { "GET" },
                    "headers": {}, "hasPostData": post}}),
        ));
    }

    #[test]
    fn the_owners_form_sent_again_stays_the_owners() {
        let mut logs = logs();
        logs.set_owner_control(true);
        form(&mut logs, "1", "http://127.0.0.1/login", true);
        logs.set_owner_control(false);
        logs.owner_grace = None;
        // A reload or a history step sends the body again, at the agent's request.
        form(&mut logs, "2", "http://127.0.0.1/login", true);
        // The same address without a body, or another form, is the agent's.
        form(&mut logs, "3", "http://127.0.0.1/login", false);
        form(&mut logs, "4", "http://127.0.0.1/search", true);
        let marked: Vec<bool> = logs
            .requests(true)
            .iter()
            .map(|r| r.owner_control)
            .collect();
        assert_eq!(marked, [true, true, false, false]);
        // Kept to the newest 64 addresses, and gone with the logs.
        logs.set_owner_control(true);
        for k in 0..OWNER_POSTS {
            form(
                &mut logs,
                &format!("o{k}"),
                &format!("http://127.0.0.1/f{k}"),
                true,
            );
        }
        logs.set_owner_control(false);
        logs.owner_grace = None;
        assert_eq!(logs.owner_posts.len(), OWNER_POSTS);
        form(&mut logs, "5", "http://127.0.0.1/login", true);
        assert!(!logs.request_entry(logs.last_n).expect("kept").owner_control);
        form(&mut logs, "6", "http://127.0.0.1/f0", true);
        assert!(logs.request_entry(logs.last_n).expect("kept").owner_control);
        logs.end();
        assert!(logs.owner_posts.is_empty());
    }

    #[test]
    fn a_request_just_after_the_give_back_is_still_the_owners() {
        let mut logs = logs();
        logs.set_owner_control(true);
        logs.set_owner_control(false);
        sent(&mut logs, "1", "L", "http://127.0.0.1/late", "Document");
        assert!(logs.request_entry(1).expect("kept").owner_control);
        logs.owner_grace = Some(Instant::now());
        sent(&mut logs, "2", "L", "http://127.0.0.1/later", "Document");
        assert!(!logs.request_entry(2).expect("kept").owner_control);
        // A give-back without a take leaves no grace.
        let mut shared = super::tests::logs();
        shared.set_owner_control(false);
        assert_eq!(shared.owner_grace, None);
        // A new page forgets the owner of a crashed one, and the grace of a give-back.
        logs.set_owner_control(true);
        logs.set_owner_control(false);
        logs.reset_owner_control();
        sent(&mut logs, "3", "L", "http://127.0.0.1/new", "Document");
        assert!(!logs.request_entry(3).expect("kept").owner_control);
    }
}
