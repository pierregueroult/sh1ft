//! What `console`, `requests` and `request <n>` print, from the task's record. The text is the
//! page's, returned raw but for its line breaks: its continuation lines are indented, so it
//! never passes for a line of the report. Whoever prints it escapes its control characters.

use crate::detail::{Body, RequestDetail, extension};
use crate::logs::cut;
use crate::{ConsoleEntry, Level, RequestEntry, TaskRecord};
use std::time::{SystemTime, UNIX_EPOCH};

/// An answer of `console` or `requests` holds at most this many characters.
const ANSWER_LIMIT: usize = 40_000;
/// A body of `request` longer than this many characters is not printed whole.
const BODY_LIMIT: usize = 20_000;
/// A URL on a line of `requests` is cut at this many characters.
const URL_LIMIT: usize = 500;
/// The resource types `requests` hides when they succeed, without `--static`.
const STATIC_RESOURCES: [&str; 5] = ["Image", "Font", "Script", "Stylesheet", "Media"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleQuery {
    /// Entries of this level or above are printed.
    pub level: Level,
    /// Since the browser started, with the navigations, not only since the last one.
    pub all: bool,
    /// Empties the console log once printed.
    pub clear: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestsQuery {
    /// Keeps the URLs that contain this text.
    pub filter: Option<String>,
    /// Lists the successful static resources too.
    pub static_too: bool,
    /// Since the browser started, not only since the last navigation.
    pub all: bool,
    /// Empties the request log once printed.
    pub clear: bool,
}

/// What `console` prints, oldest first.
pub fn console(record: &TaskRecord, query: &ConsoleQuery) -> String {
    console_of(record, query, |_| true)
}

/// The console errors the page's bug counts hold (`page_bugs`), as `console error` prints
/// them: since the last navigation, without Chromium's own `Failed to load resource` lines,
/// whose requests are counted instead.
pub fn page_errors(record: &TaskRecord) -> String {
    let query = ConsoleQuery {
        level: Level::Error,
        all: false,
        clear: false,
    };
    console_of(record, &query, |entry| !entry.from_network)
}

/// `console`, printing only the entries `kept` keeps.
fn console_of(
    record: &TaskRecord,
    query: &ConsoleQuery,
    kept: impl Fn(&ConsoleEntry) -> bool,
) -> String {
    let log = record.console();
    let entries = if query.all {
        &log.entries[..]
    } else {
        log.since_mark()
    };
    let first = log.first + (log.entries.len() - entries.len()) as u64;
    // `Level` is declared from the most severe: "or above" is "not after".
    let shown = |entry: &ConsoleEntry| entry.level as u8 <= query.level as u8 && kept(entry);
    // Each block is a printed line or lines, and whether it is an entry.
    let mut blocks = Vec::new();
    let mut marks = log
        .marks
        .iter()
        .filter(|mark| query.all && mark.at_console >= log.first)
        .peekable();
    for (number, entry) in (first..).zip(entries) {
        while let Some(mark) = marks.next_if(|mark| mark.at_console <= number) {
            blocks.push((navigation(&mark.url), false));
        }
        if shown(entry) {
            blocks.push((indented(&console_line(entry)), true));
        }
    }
    blocks.extend(marks.map(|mark| (navigation(&mark.url), false)));
    // The dropped entries are the ones before `log.first`: without `--all`, only those after
    // the last navigation were in view.
    let in_view = match log.marks.last() {
        Some(mark) if !query.all => log.dropped.min(log.first.saturating_sub(mark.at_console)),
        _ => log.dropped,
    };
    let dropped = match in_view {
        0 => None,
        1 => Some("1 older entry was dropped".to_owned()),
        n => Some(format!("{n} older entries were dropped")),
    };
    if query.clear {
        record.clear_console(log.first + log.entries.len() as u64);
    }
    answer(dropped, &blocks, "a level (error, warning)")
}

/// What `requests` prints, oldest first.
pub fn requests(record: &TaskRecord, query: &RequestsQuery) -> String {
    // Read first: a request that starts during the command is neither printed nor cleared.
    let last = record.requests(true).last().map_or(0, |entry| entry.n);
    let blocks: Vec<(String, bool)> = record
        .requests(query.all)
        .iter()
        .filter(|entry| entry.n <= last)
        .filter(|entry| query.static_too || !successful_static(entry))
        .filter(|entry| {
            query
                .filter
                .as_ref()
                .is_none_or(|text| entry.url.contains(text))
        })
        .map(|entry| (indented(&request_line(entry)), true))
        .collect();
    if query.clear {
        record.clear_requests(last);
    }
    answer(None, &blocks, "--filter")
}

/// What `request <n>` prints, and the response body to write as `response-<n>.<ext>` when it
/// is binary or too long to print.
pub fn request(detail: &RequestDetail) -> (String, Option<(Vec<u8>, &'static str)>) {
    let entry = &detail.entry;
    let first = format!("{} {} {}", entry.n, entry.method, entry.url);
    let mut lines = vec![indented(&first)];
    let status = match (entry.status, &entry.failure) {
        (Some(status), None) => format!("Status: {status}"),
        (Some(status), Some(failure)) => format!("Status: {status}, failed: {failure}"),
        (None, Some(failure)) => format!("Status: failed {failure}"),
        (None, None) => "Status: pending".to_owned(),
    };
    lines.push(indented(&status));
    lines.push(format!("Type: {}", entry.resource.to_ascii_lowercase()));
    lines.extend(entry.size.map(|size| format!("Size: {size} B")));
    lines.extend(millis(entry).map(|ms| format!("Time: {ms} ms")));
    section(&mut lines, "Request headers:", &entry.request_headers);
    if let Some(data) = &detail.post_data {
        lines.push("\nRequest body:".to_owned());
        let total = data.chars().count();
        if total > BODY_LIMIT {
            lines.push(quoted(&cut(data, BODY_LIMIT)));
            lines.push(format!("(first {BODY_LIMIT} of {total} characters)"));
        } else {
            lines.push(quoted(data));
        }
    }
    section(&mut lines, "Response headers:", &entry.response_headers);
    let mut file = None;
    match &detail.body {
        Body::Text(text) => {
            let total = text.chars().count();
            if total > BODY_LIMIT {
                let ext = extension(entry.mime.as_deref().unwrap_or_default());
                file = Some((text.clone().into_bytes(), ext));
                lines.push(format!("\nResponse body: {total} characters"));
            } else {
                lines.push(format!("\nResponse body:\n{}", quoted(text)));
            }
        }
        Body::Binary(bytes, ext) => {
            file = Some((bytes.clone(), *ext));
            lines.push(format!("\nResponse body: {} bytes, binary", bytes.len()));
        }
        Body::Gone(why) => {
            let why = indented(why);
            lines.push(format!("\nResponse body: not available ({why})"));
        }
        Body::Pending => lines.push("\nResponse body: not received yet".to_owned()),
    }
    (lines.join("\n"), file)
}

fn section(lines: &mut Vec<String>, title: &str, headers: &[(String, String)]) {
    lines.push(format!("\n{title}"));
    if headers.is_empty() {
        lines.push("  (none)".to_owned());
    }
    // Chromium joins a repeated header's values with newlines: they stay under its name.
    lines.extend(
        headers
            .iter()
            .map(|(name, value)| format!("  {}", indented(&format!("{name}: {value}")))),
    );
}

/// `text` with every kind of line break as `\n`.
fn newlines(text: &str) -> String {
    let breaks = ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'];
    text.replace("\r\n", "\n").replace(breaks, "\n")
}

/// A page's text on a line of the report: its other lines are indented, never taken for the
/// report's own. A line already indented that far, a stack's, stays as it is.
fn indented(text: &str) -> String {
    let text = newlines(text);
    let mut lines = text.split('\n');
    let mut out = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        out.push_str(if line.starts_with("    ") {
            "\n"
        } else {
            "\n    "
        });
        out.push_str(line);
    }
    out
}

/// A body under its title, every line of it indented.
fn quoted(text: &str) -> String {
    format!("  {}", newlines(text).replace('\n', "\n  "))
}

fn navigation(url: &str) -> String {
    indented(&format!("-- navigated to {url}"))
}

/// The newest blocks that fit in an answer, in order, under `head`, and how many entries did
/// not fit, with the option that narrows the command (`narrow`).
fn answer(head: Option<String>, blocks: &[(String, bool)], narrow: &str) -> String {
    let length = |text: &str| text.chars().count() + 1;
    let room = ANSWER_LIMIT - head.as_deref().map_or(0, length);
    let older = |n: usize| format!("{n} older entries: run with {narrow}");
    let fits = |room: usize| {
        let mut taken = 0;
        blocks
            .iter()
            .rev()
            .take_while(|(text, _)| {
                taken += length(text);
                // The last line has no newline.
                taken <= room + 1
            })
            .count()
    };
    let mut kept = fits(room);
    if kept < blocks.len() {
        kept = fits(room - length(&older(blocks.len())));
    }
    let (left, printed) = blocks.split_at(blocks.len() - kept);
    let left = left.iter().filter(|(_, entry)| *entry).count();
    head.into_iter()
        .chain(printed.iter().map(|(text, _)| text.clone()))
        .chain((left > 0).then(|| older(left)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn console_line(entry: &ConsoleEntry) -> String {
    let level = match entry.level {
        Level::Error => "error",
        Level::Warning => "warning",
        Level::Info => "info",
        Level::Debug => "debug",
    };
    // The source goes on the first line, before an error's stack.
    let stack = entry.text.find("\n    at ").unwrap_or(entry.text.len());
    let (text, stack) = entry.text.split_at(stack);
    let source = entry
        .source
        .as_ref()
        .map_or_else(String::new, |source| format!(" ({source})"));
    format!("[{level}] {} {text}{source}{stack}", clock(entry.at))
}

fn request_line(entry: &RequestEntry) -> String {
    let status = match (entry.status, &entry.failure) {
        (Some(status), None) => status.to_string(),
        (Some(status), Some(_)) if status >= 400 => status.to_string(),
        (_, Some(failure)) => format!("failed {failure}"),
        (None, None) => "pending".to_owned(),
    };
    let mut about = vec![entry.resource.to_ascii_lowercase()];
    if entry.failure.is_none() {
        about.extend(entry.size.map(|size| format!("{size} B")));
        about.extend(millis(entry).map(|ms| format!("{ms} ms")));
    }
    format!(
        "{} {} {status} {} ({})",
        entry.n,
        entry.method,
        cut(&entry.url, URL_LIMIT),
        about.join(", ")
    )
}

/// A static resource that did not fail: loaded, or still loading.
fn successful_static(entry: &RequestEntry) -> bool {
    STATIC_RESOURCES.contains(&entry.resource.as_str())
        && entry.failure.is_none()
        && entry.status.is_none_or(|status| status < 400)
}

fn millis(entry: &RequestEntry) -> Option<u128> {
    let ended = entry.ended?;
    Some(ended.saturating_duration_since(entry.started).as_millis())
}

/// The local time of day, `14:03:12.408`.
fn clock(at: SystemTime) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = libc::time_t::try_from(since.as_secs()).unwrap_or_default();
    // SAFETY: `tm` is plain data that zeros are valid for, and `localtime_r` writes only to it.
    let time = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut time);
        time
    };
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
        since.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detail::{Body, RequestDetail, mask_headers};
    use crate::logs::tests::{PAGE, event};
    use crate::{BrowserError, ConsoleEntry, Level, Recorder, RequestEntry, TaskRecord};
    use serde_json::json;
    use std::path::Path;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn record(name: &str) -> TaskRecord {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("report-{name}-{}", std::process::id()));
        let record = TaskRecord::open(dir.join("counters.json"));
        record.set_main_session(PAGE);
        record
    }

    fn say(record: &TaskRecord, kind: &str, text: &str) {
        record.record(&event(
            PAGE,
            "Runtime.consoleAPICalled",
            json!({"type": kind, "args": [{"type": "string", "value": text}]}),
        ));
    }

    fn navigate(record: &TaskRecord, loader: &str, url: &str) {
        record.record(&event(
            PAGE,
            "Page.frameNavigated",
            json!({"frame": {"id": "T", "loaderId": loader, "url": url}}),
        ));
    }

    fn send(record: &TaskRecord, id: &str, url: &str, kind: &str) {
        record.record(&event(
            PAGE,
            "Network.requestWillBeSent",
            json!({"requestId": id, "loaderId": "L", "type": kind,
                "request": {"url": url, "method": "GET", "headers": {}}}),
        ));
    }

    fn answer(record: &TaskRecord, id: &str, status: u16) {
        record.record(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": id, "response": {"status": status, "headers": {}}}),
        ));
        record.record(&event(
            PAGE,
            "Network.loadingFinished",
            json!({"requestId": id, "encodedDataLength": 312}),
        ));
    }

    fn fail(record: &TaskRecord, id: &str) {
        record.record(&event(
            PAGE,
            "Network.loadingFailed",
            json!({"requestId": id, "errorText": "net::ERR_CONNECTION_REFUSED"}),
        ));
    }

    fn all_console() -> ConsoleQuery {
        ConsoleQuery {
            level: Level::Debug,
            all: false,
            clear: false,
        }
    }

    fn all_requests() -> RequestsQuery {
        RequestsQuery {
            filter: None,
            static_too: false,
            all: false,
            clear: false,
        }
    }

    /// The lines without their times.
    fn untimed(text: &str) -> Vec<String> {
        text.lines()
            .map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
                [level, _, ref rest @ ..] if level.starts_with('[') => {
                    format!("{level} {}", rest.join(" "))
                }
                _ => line.to_owned(),
            })
            .collect()
    }

    fn entry() -> RequestEntry {
        let started = Instant::now();
        RequestEntry {
            n: 12,
            request_id: "1".to_owned(),
            session: PAGE.to_owned(),
            loader_id: "L".to_owned(),
            method: "POST".to_owned(),
            url: "http://localhost:3000/api/bookings".to_owned(),
            resource: "Fetch".to_owned(),
            status: Some(500),
            failure: None,
            canceled: false,
            size: Some(312),
            started,
            ended: Some(started + Duration::from_millis(45)),
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            mime: Some("application/json".to_owned()),
            after_mark: true,
            owner_control: false,
            has_post_data: false,
        }
    }

    fn detail(body: Body) -> RequestDetail {
        RequestDetail {
            entry: entry(),
            post_data: None,
            body,
        }
    }

    #[test]
    fn console_lines_read_as_the_spec_shows() {
        let at = UNIX_EPOCH + Duration::from_millis(1_766_498_592_408);
        let time = clock(at);
        assert_eq!(time.len(), "14:03:12.408".len());
        assert!(time.ends_with(":12.408"), "{time}");
        let mut entry = ConsoleEntry {
            at,
            level: Level::Error,
            text: "Uncaught TypeError: rooms is undefined".to_owned(),
            source: Some("http://localhost:3000/app.js:12:5".to_owned()),
            from_network: false,
        };
        let line = format!(
            "[error] {time} Uncaught TypeError: rooms is undefined (http://localhost:3000/app.js:12:5)"
        );
        assert_eq!(console_line(&entry), line);
        entry.text.push_str("\n    at load (app.js:12:5)");
        assert_eq!(
            console_line(&entry),
            format!("{line}\n    at load (app.js:12:5)"),
            "the source stays on the first line"
        );
        entry.source = None;
        entry.text = "prêt".to_owned();
        entry.level = Level::Info;
        assert_eq!(console_line(&entry), format!("[info] {time} prêt"));
    }

    /// The page's errors leave out Chromium's network lines, which `console error` keeps.
    #[test]
    fn page_errors_leave_the_network_lines_out() {
        let record = record("page-errors");
        say(&record, "error", "rooms is undefined");
        say(&record, "warning", "slow");
        record.record(&event(
            PAGE,
            "Log.entryAdded",
            json!({"entry": {"source": "network", "level": "error",
                "text": "Failed to load resource: the server responded with a status of 500"}}),
        ));
        let errors = ConsoleQuery {
            level: Level::Error,
            ..all_console()
        };
        assert_eq!(untimed(&console(&record, &errors)).len(), 2);
        assert_eq!(
            untimed(&page_errors(&record)),
            ["[error] rooms is undefined"]
        );
    }

    #[test]
    fn levels_filter_at_or_above() {
        let record = record("levels");
        for kind in ["error", "warning", "log", "debug"] {
            say(&record, kind, kind);
        }
        let at = |level| {
            let query = ConsoleQuery {
                level,
                ..all_console()
            };
            untimed(&console(&record, &query))
        };
        assert_eq!(at(Level::Error), ["[error] error"]);
        assert_eq!(at(Level::Warning), ["[error] error", "[warning] warning"]);
        assert_eq!(at(Level::Info).len(), 3);
        assert_eq!(at(Level::Debug).len(), 4);
    }

    #[test]
    fn all_shows_navigations() {
        let record = record("navigations");
        say(&record, "log", "avant");
        navigate(&record, "L", "http://localhost:3000/rooms");
        say(&record, "log", "après");
        navigate(&record, "M", "http://localhost:3000/spa");
        assert_eq!(console(&record, &all_console()), "");
        let all = ConsoleQuery {
            all: true,
            ..all_console()
        };
        assert_eq!(
            untimed(&console(&record, &all)),
            [
                "[info] avant",
                "-- navigated to http://localhost:3000/rooms",
                "[info] après",
                "-- navigated to http://localhost:3000/spa",
            ]
        );
    }

    #[test]
    fn dropped_entries_are_said() {
        let record = record("dropped");
        for i in 0..1_312 {
            say(&record, "log", &format!("n{i}"));
        }
        let text = console(&record, &all_console());
        assert_eq!(text.lines().next(), Some("312 older entries were dropped"));
        assert_eq!(text.lines().count(), 1_001);
    }

    #[test]
    fn the_newest_entries_that_fit_are_printed() {
        let record = record("fit");
        for i in 0..100 {
            say(&record, "log", &format!("n{i} {}", "é".repeat(1_000)));
        }
        let text = console(&record, &all_console());
        assert!(text.chars().count() <= 40_000);
        let kept = text.lines().count() - 1;
        assert!(kept >= 38, "{kept}");
        assert!(text.contains(" n99 ") && !text.contains(&format!(" n{} ", 99 - kept)));
        assert_eq!(
            text.lines().last(),
            Some(
                format!(
                    "{} older entries: run with a level (error, warning)",
                    100 - kept
                )
                .as_str()
            )
        );
    }

    #[test]
    fn requests_cut_name_their_filter() {
        let record = record("requests-cut");
        for i in 0..100 {
            let id = i.to_string();
            let url = format!("http://localhost/{}", "é".repeat(1_000));
            send(&record, &id, &url, "Fetch");
            answer(&record, &id, 200);
        }
        let text = requests(&record, &all_requests());
        let kept = text.lines().count() - 1;
        assert_eq!(
            text.lines().last(),
            Some(format!("{} older entries: run with --filter", 100 - kept).as_str())
        );
    }

    #[test]
    fn page_text_never_starts_a_line() {
        let record = record("forged");
        say(&record, "log", "a\n[error] 14:00:00.000 fake");
        say(&record, "log", "b\n-- navigated to http://x");
        say(&record, "log", "c\r\nd\re\u{2028}f\u{2029}g\u{85}h");
        assert_eq!(
            untimed(&console(&record, &all_console())),
            [
                "[info] a",
                "    [error] 14:00:00.000 fake",
                "[info] b",
                "    -- navigated to http://x",
                "[info] c",
                "    d",
                "    e",
                "    f",
                "    g",
                "    h",
            ]
        );

        let forged = "ok\r\nResponse headers:\u{2028}x";
        let mut detail = detail(Body::Text(forged.to_owned()));
        detail.post_data = Some("\nResponse headers:".to_owned());
        detail.entry.response_headers = vec![("X".to_owned(), "1\r2".to_owned())];
        let (text, _) = request(&detail);
        assert!(!text.contains(['\r', '\u{2028}']), "{text:?}");
        let headings = text.lines().filter(|line| *line == "Response headers:");
        assert_eq!(headings.count(), 1, "{text}");
        assert!(
            text.contains("\nRequest body:\n  \n  Response headers:\n"),
            "{text}"
        );
        assert!(text.contains("  X: 1\n    2\n"), "{text}");
        assert!(
            text.ends_with("Response body:\n  ok\n  Response headers:\n  x"),
            "{text}"
        );
    }

    #[test]
    fn only_drops_in_view_are_said() {
        let record = record("dropped-window");
        for i in 0..1_010 {
            say(&record, "log", &format!("old{i}"));
        }
        navigate(&record, "L", "http://localhost/next");
        say(&record, "log", "new");
        let text = console(&record, &all_console());
        assert_eq!(
            untimed(&text),
            ["[info] new"],
            "dropped before the navigation"
        );
        for i in 0..1_004 {
            say(&record, "log", &format!("n{i}"));
        }
        let text = console(&record, &all_console());
        assert_eq!(text.lines().next(), Some("5 older entries were dropped"));
        let all = ConsoleQuery {
            all: true,
            ..all_console()
        };
        let text = console(&record, &all);
        assert!(
            text.starts_with("1015 older entries were dropped\n"),
            "{}",
            &text[..60]
        );
    }

    #[test]
    fn a_pending_request_outlives_a_clear() {
        let record = record("clear-pending");
        send(&record, "1", "http://localhost/slow", "Fetch");
        send(&record, "2", "http://localhost/done", "Fetch");
        answer(&record, "2", 200);
        send(&record, "3", "http://localhost/slower", "Fetch");
        let query = RequestsQuery {
            clear: true,
            ..all_requests()
        };
        assert_eq!(requests(&record, &query).lines().count(), 3);
        record.take_new();
        fail(&record, "1");
        answer(&record, "3", 500);
        assert_eq!(record.take_new().failed_requests, 2);
        assert_eq!(record.page_bugs(), 2);
        let text = requests(&record, &all_requests());
        assert!(
            text.starts_with("1 GET failed net::ERR_CONNECTION_REFUSED"),
            "{text}"
        );
        assert!(text.contains("\n3 GET 500 "), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
        assert_eq!(record.request_entry(3).map(|entry| entry.n), Ok(3));
        assert!(record.request_entry(2).is_err());
    }

    #[test]
    fn clear_empties_after_printing() {
        let record = record("clear");
        say(&record, "log", "un");
        send(&record, "1", "http://localhost:3000/a", "Fetch");
        let query = ConsoleQuery {
            level: Level::Error,
            clear: true,
            ..all_console()
        };
        assert_eq!(console(&record, &query), "", "the level hides it");
        assert_eq!(console(&record, &all_console()), "", "cleared all the same");
        answer(&record, "1", 200);
        let query = RequestsQuery {
            clear: true,
            ..all_requests()
        };
        assert!(requests(&record, &query).starts_with("1 GET 200"));
        assert_eq!(requests(&record, &all_requests()), "");
        say(&record, "log", "deux");
        send(&record, "2", "http://localhost:3000/b", "Fetch");
        assert_eq!(untimed(&console(&record, &all_console())), ["[info] deux"]);
        assert!(requests(&record, &all_requests()).starts_with("2 GET"));
        assert!(matches!(
            record.request_entry(1),
            Err(BrowserError::UnknownRequest {
                kept: Some((2, 2)),
                ..
            })
        ));
    }

    #[test]
    fn request_lines_read_as_the_spec_shows() {
        assert_eq!(
            request_line(&entry()),
            "12 POST 500 http://localhost:3000/api/bookings (fetch, 312 B, 45 ms)"
        );
        let mut failed = entry();
        (failed.n, failed.status, failed.size) = (13, None, None);
        failed.method = "GET".to_owned();
        failed.url = "http://localhost:4000/health".to_owned();
        failed.failure = Some("net::ERR_CONNECTION_REFUSED".to_owned());
        assert_eq!(
            request_line(&failed),
            "13 GET failed net::ERR_CONNECTION_REFUSED http://localhost:4000/health (fetch)"
        );
        failed.failure = None;
        failed.ended = None;
        failed.resource = "Image".to_owned();
        failed.url = format!("http://localhost/{}", "é".repeat(600));
        let line = request_line(&failed);
        assert!(line.starts_with("13 GET pending http://localhost/é"));
        assert!(line.ends_with("é (image)"));
        assert_eq!(line.chars().count(), "13 GET pending  (image)".len() + 500);
    }

    #[test]
    fn requests_hide_successful_static_ones() {
        let record = record("static");
        let kinds = ["Image", "Font", "Script", "Stylesheet", "Media", "Fetch"];
        for (i, kind) in kinds.iter().enumerate() {
            let id = i.to_string();
            send(&record, &id, &format!("http://localhost/{kind}"), kind);
            answer(&record, &id, 200);
        }
        let text = requests(&record, &all_requests());
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.starts_with("6 GET 200 http://localhost/Fetch (fetch, 312 B, "));
        let query = RequestsQuery {
            static_too: true,
            ..all_requests()
        };
        assert_eq!(requests(&record, &query).lines().count(), 6);
    }

    #[test]
    fn a_failed_static_one_is_listed() {
        let record = record("failed-static");
        send(&record, "1", "http://localhost/a.png", "Image");
        fail(&record, "1");
        send(&record, "2", "http://localhost/b.css", "Stylesheet");
        answer(&record, "2", 404);
        let text = requests(&record, &all_requests());
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn filter_is_a_substring() {
        let record = record("filter");
        send(&record, "1", "http://localhost/api/rooms", "Fetch");
        send(&record, "2", "http://localhost/health", "Fetch");
        let query = RequestsQuery {
            filter: Some("api/".to_owned()),
            ..all_requests()
        };
        assert_eq!(
            requests(&record, &query),
            "1 GET pending http://localhost/api/rooms (fetch)"
        );
    }

    #[test]
    fn a_request_prints_its_two_sides() {
        let mut detail = detail(Body::Text("{\"error\": \"complet\"}".to_owned()));
        detail.entry.request_headers = mask_headers(&[
            ("Accept".to_owned(), "*/*".to_owned()),
            ("Cookie".to_owned(), "session=brumelonde".to_owned()),
        ]);
        detail.post_data = Some("{\"room\": 3}".to_owned());
        let (text, file) = request(&detail);
        assert_eq!(file, None);
        assert_eq!(
            text,
            "12 POST http://localhost:3000/api/bookings\n\
             Status: 500\n\
             Type: fetch\n\
             Size: 312 B\n\
             Time: 45 ms\n\
             \nRequest headers:\n  Accept: */*\n  Cookie: <hidden, 18 characters>\n\
             \nRequest body:\n  {\"room\": 3}\n\
             \nResponse headers:\n  (none)\n\
             \nResponse body:\n  {\"error\": \"complet\"}"
        );
    }

    #[test]
    fn a_body_that_is_not_there_says_why() {
        let gone = detail(Body::Gone("the browser stopped since".to_owned()));
        assert!(
            request(&gone)
                .0
                .ends_with("Response body: not available (the browser stopped since)")
        );
        let pending = detail(Body::Pending);
        assert!(
            request(&pending)
                .0
                .ends_with("Response body: not received yet")
        );
    }

    #[test]
    fn a_big_body_goes_to_a_file() {
        let limit = "é".repeat(20_000);
        let (text, file) = request(&detail(Body::Text(limit.clone())));
        assert!(file.is_none() && text.ends_with(&limit));

        let big = "é".repeat(20_001);
        let (text, file) = request(&detail(Body::Text(big.clone())));
        assert_eq!(file, Some((big.into_bytes(), "json")));
        assert!(text.ends_with("Response body: 20001 characters"), "{text}");

        let (text, file) = request(&detail(Body::Binary(vec![0, 1, 2], "png")));
        assert_eq!(file, Some((vec![0, 1, 2], "png")));
        assert!(text.ends_with("Response body: 3 bytes, binary"), "{text}");
    }

    #[test]
    fn a_big_request_body_is_cut() {
        let mut detail = detail(Body::Pending);
        detail.post_data = Some("é".repeat(20_005));
        let (text, _) = request(&detail);
        assert!(text.contains("\n(first 20000 of 20005 characters)\n"));
        assert_eq!(text.matches('é').count(), 20_000);
    }

    #[test]
    fn header_values_are_cut_at_2000() {
        let mut detail = detail(Body::Pending);
        detail.entry.response_headers = mask_headers(&[("X-Long".to_owned(), "é".repeat(3_000))]);
        let (text, _) = request(&detail);
        assert_eq!(text.matches('é').count(), 2_000);
    }

    #[test]
    fn an_unknown_number_says_the_kept_range() {
        let error = BrowserError::UnknownRequest {
            asked: 3,
            kept: Some((340, 839)),
        };
        assert!(error.to_string().contains("kept: 340 to 839"));
    }

    #[test]
    fn the_clock_is_the_time_of_day() {
        // Every time zone is a whole number of minutes away: seconds and millis stand.
        assert!(clock(SystemTime::UNIX_EPOCH).ends_with(":00.000"));
    }
}
