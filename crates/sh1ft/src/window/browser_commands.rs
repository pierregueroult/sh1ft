//! What an agent's browser command does once the window has routed it: on the page of a
//! browser it started, or on the task's record for the three log readers, which never start
//! one. Every text the page chose leaves here escaped ([`text::clean`]), printed or written.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sh1ft_api::{ApiError, BrowserCommand, BugCounts, ErrorCode, text};
use sh1ft_browser::detail::request_detail;
use sh1ft_browser::files::{cut_lines, write_numbered};
use sh1ft_browser::fleet;
use sh1ft_browser::report::{self, ConsoleQuery, RequestsQuery};
use sh1ft_browser::{Browser, BrowserError, Control, Level, NewCounts, PageInfo, TaskRecord};

use crate::browser::overlay::BugChip;

/// A snapshot, a `console` or a `requests` prints at most this many characters.
const PRINTED_LIMIT: usize = 40_000;
/// An `eval` value longer than this many characters goes to a file.
const VALUE_LIMIT: usize = 20_000;
/// `find` prints at most this many matches.
const FIND_MATCHES: usize = 50;
/// A bug panel in the pane shows at most this many characters.
const PANEL_LIMIT: usize = 20_000;
/// How long a bug panel waits for a request's bodies before saying them gone.
const PANEL_TIMEOUT: Duration = Duration::from_secs(5);

/// How the window treats a command: the spec's table of step 2, "Queue, owner control and
/// history".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rules {
    /// It starts the task's browser when it has none; else it reads the task's record and
    /// answers `no_browser` without one.
    pub starts_browser: bool,
    /// Refused with `owner_has_control` while the owner has taken the page.
    pub refused_under_control: bool,
    /// It holds off the idle stop.
    pub counts_as_use: bool,
    /// The sidebar's thumbnail is taken after it.
    pub thumbnail: bool,
}

pub(super) fn rules(command: &BrowserCommand) -> Rules {
    let page = |refused_under_control| Rules {
        starts_browser: true,
        refused_under_control,
        counts_as_use: true,
        thumbnail: true,
    };
    match command {
        BrowserCommand::Console { .. }
        | BrowserCommand::Requests { .. }
        | BrowserCommand::Request { .. }
        // Answered before any browser is asked for.
        | BrowserCommand::Close
        | BrowserCommand::Help => Rules {
            starts_browser: false,
            refused_under_control: false,
            counts_as_use: false,
            thumbnail: false,
        },
        // A navigation is refused by the page itself, under the owner's control.
        BrowserCommand::Eval { .. } => page(true),
        BrowserCommand::Open { .. }
        | BrowserCommand::Goto { .. }
        | BrowserCommand::Reload
        | BrowserCommand::GoBack
        | BrowserCommand::GoForward
        | BrowserCommand::Screenshot { .. }
        | BrowserCommand::Resize { .. }
        | BrowserCommand::Snapshot { .. }
        | BrowserCommand::Find { .. } => page(false),
    }
}

/// What a command gave, before the window adds what it knows (a restart, the bug counts).
#[derive(Debug, Default)]
pub(super) struct Answer {
    /// Where the page is; `None` for a log reader of a browser that no longer runs.
    pub info: Option<PageInfo>,
    /// The block it read, escaped and cut.
    pub text: Option<String>,
    pub file: Option<PathBuf>,
}

/// Runs a page `command` on `browser`, then reads where the page is; a file goes to its
/// `filename`, else to a new file in `files` (the task's files folder).
pub(super) async fn run_command(
    browser: &Browser,
    command: BrowserCommand,
    timeout: Duration,
    files: Option<PathBuf>,
) -> Result<Answer, ApiError> {
    if let Some(refused) = refused_now(&command, browser.control()) {
        return Err(refused);
    }
    let deadline = Instant::now() + timeout;
    let page = browser.page();
    let mut answer = Answer::default();
    let info = match command {
        BrowserCommand::Open { url: Some(url) } | BrowserCommand::Goto { url } => {
            page.goto(&url, timeout).await
        }
        BrowserCommand::Open { url: None } => page.info().await,
        BrowserCommand::Reload => page.reload(timeout).await,
        BrowserCommand::GoBack => page.go_back(timeout).await,
        BrowserCommand::GoForward => page.go_forward(timeout).await,
        BrowserCommand::Resize { width, height } => match page.resize(width, height).await {
            Ok(()) => page.info().await,
            Err(error) => Err(error),
        },
        BrowserCommand::Screenshot {
            full_page,
            filename,
            target,
        } => {
            // A file that cannot be written is refused before the capture.
            if let Some(path) = &filename {
                writable_parent(path)?;
            }
            answer.file = Some(match target {
                Some(target) => {
                    let (png, label) = match page.element_screenshot(&target, timeout).await {
                        Ok(done) => done,
                        Err(error) => {
                            return Err(stale_or(error, browser, deadline, files.as_deref()).await);
                        }
                    };
                    match filename {
                        Some(path) => write_file(&path, &png)?,
                        None => {
                            let label = file_label(&label);
                            let name = |n: u64| format!("screenshot-{n}-{label}.png");
                            write_new(files.as_deref(), &name, &png)?
                        }
                    }
                }
                None => {
                    let png = page.screenshot(full_page).await.map_err(api_error_of)?;
                    match filename {
                        Some(path) => write_file(&path, &png)?,
                        None => write_new_screenshot(files.as_deref(), full_page, &png)?,
                    }
                }
            });
            page.info().await
        }
        BrowserCommand::Snapshot {
            target,
            depth,
            filename,
        } => {
            if let Some(path) = &filename {
                writable_parent(path)?;
            }
            let yaml = match page.snapshot(target.as_deref(), depth, timeout).await {
                Ok(done) => done,
                Err(error) => {
                    return Err(stale_or(error, browser, deadline, files.as_deref()).await);
                }
            };
            let part = if target.is_some() { "-part" } else { "" };
            let (text, file) = print_snapshot(&yaml, part, filename, files.as_deref())?;
            answer.text = Some(text);
            answer.file = Some(file);
            page.info().await
        }
        BrowserCommand::Find { text: wanted } => {
            let yaml = page
                .snapshot(None, None, timeout)
                .await
                .map_err(api_error_of)?;
            let (text, file) = found(&yaml, &wanted, files.as_deref())?;
            answer.text = Some(text);
            answer.file = file;
            page.info().await
        }
        BrowserCommand::Eval { js, target } => {
            let value = match page.eval(&js, target.as_deref(), timeout).await {
                Ok(done) => done,
                Err(error) => {
                    return Err(stale_or(error, browser, deadline, files.as_deref()).await);
                }
            };
            let (text, file) = value_of(&value, files.as_deref())?;
            answer.text = Some(text);
            answer.file = file;
            page.info().await
        }
        BrowserCommand::Console { .. }
        | BrowserCommand::Requests { .. }
        | BrowserCommand::Request { .. }
        | BrowserCommand::Close
        | BrowserCommand::Help => Err(BrowserError::Refused("not a page command".into())),
    };
    answer.info = Some(info.map_err(api_error_of)?);
    Ok(answer)
}

/// Runs a log reader on the task's `record`; `browser`, while it runs, names the page and
/// holds the bodies `request` reads.
pub(super) async fn read_logs(
    record: Arc<TaskRecord>,
    browser: Option<Arc<Browser>>,
    command: BrowserCommand,
    timeout: Duration,
    files: Option<PathBuf>,
) -> Result<Answer, ApiError> {
    let mut answer = Answer::default();
    let text = match command {
        BrowserCommand::Console { level, all, clear } => {
            let query = ConsoleQuery {
                level: level_of(level.as_deref())?,
                all,
                clear,
            };
            report::console(&record, &query)
        }
        BrowserCommand::Requests {
            filter,
            static_too,
            all,
            clear,
        } => {
            let query = RequestsQuery {
                filter,
                static_too,
                all,
                clear,
            };
            report::requests(&record, &query)
        }
        BrowserCommand::Request { n } => {
            let detail = request_detail(&record, browser.as_deref(), n, timeout)
                .await
                .map_err(api_error_of)?;
            let (text, body) = report::request(&detail);
            // The bytes the server sent, never escaped: they are data, and the path says so.
            if let Some((bytes, ext)) = body {
                let name = |k: u64| format!("response-{k}.{ext}");
                answer.file = Some(write_new(files.as_deref(), &name, &bytes)?);
            }
            text
        }
        _ => {
            return Err(api_error_of(BrowserError::Refused(
                "not a log reader".into(),
            )));
        }
    };
    answer.text = Some(text::clean(&text).into_owned());
    if let Some(browser) = browser {
        answer.info = browser.page().info().await.ok();
    }
    Ok(answer)
}

/// The text of the panel a bug chip opens in the pane: the console errors its chip counts
/// (`report::page_errors`: no network line, its request has a chip), or that request as `request <n>` prints it (a
/// body too long to print is only counted: the pane writes no file). Escaped as an answer is,
/// and cut past [`PANEL_LIMIT`] with the command that prints all of it.
pub(super) async fn bug_text(
    record: Option<Arc<TaskRecord>>,
    browser: Option<Arc<Browser>>,
    chip: &BugChip,
) -> String {
    let Some(record) = record else {
        return "This task's browser keeps no logs anymore.".into();
    };
    let (text, command) = match chip {
        BugChip::Console { .. } => (report::page_errors(&record), "console error".to_owned()),
        BugChip::Request { n, .. } => {
            let detail = request_detail(&record, browser.as_deref(), *n, PANEL_TIMEOUT).await;
            let text = match detail {
                Ok(detail) => report::request(&detail).0,
                Err(error) => error.to_string(),
            };
            (text, format!("request {n}"))
        }
    };
    let cut = cut_lines(&text::clean(&text), PANEL_LIMIT);
    if cut.cut {
        format!(
            "{}\n\nCut at {} of {} characters: run sh1ft browser {command} for all of it.",
            cut.text,
            thousands(PANEL_LIMIT),
            thousands(cut.total)
        )
    } else {
        cut.text
    }
}

/// The refusal of `command` under `control`: `owner_has_control` for a command whose rule says
/// so while the owner holds the page; `None` otherwise (a navigation is refused by the page).
fn refused_now(command: &BrowserCommand, control: Control) -> Option<ApiError> {
    (rules(command).refused_under_control && control == Control::Owner)
        .then(|| api_error_of(BrowserError::OwnerHasControl))
}

/// The answer of a log reader while the task has no logs: no browser yet, or its logs ended
/// with a close.
pub(super) fn no_browser() -> ApiError {
    ApiError {
        code: ErrorCode::NoBrowser,
        message: "this task has no browser: open a page first with 'sh1ft browser open <url>'"
            .into(),
        detail: None,
    }
}

/// The console level `console` names, `info` by default.
fn level_of(name: Option<&str>) -> Result<Level, ApiError> {
    match name.unwrap_or("info") {
        "error" => Ok(Level::Error),
        "warning" => Ok(Level::Warning),
        "info" => Ok(Level::Info),
        "debug" => Ok(Level::Debug),
        other => Err(ApiError {
            code: ErrorCode::BadRequest,
            message: format!("unknown console level {other:?}"),
            detail: None,
        }),
    }
}

/// The printed block of a snapshot and the file holding all of it: `filename`, else
/// `snapshot-r<n><part>.yml` in `files`. Past [`PRINTED_LIMIT`], its first whole lines and
/// where the rest is.
fn print_snapshot(
    yaml: &str,
    part: &str,
    filename: Option<PathBuf>,
    files: Option<&Path>,
) -> Result<(String, PathBuf), ApiError> {
    let clean = text::clean(yaml);
    let file = match filename {
        Some(path) => write_file(&path, clean.as_bytes())?,
        None => {
            let name = |n: u64| format!("snapshot-r{n}{part}.yml");
            write_new(files, &name, clean.as_bytes())?
        }
    };
    let cut = cut_lines(&clean, PRINTED_LIMIT);
    let text = if cut.cut {
        format!(
            "{}\nSnapshot cut at {} of {} characters: the whole of it is in {}. Narrow it with \
             snapshot <target>, --depth or find <text>.",
            cut.text,
            thousands(PRINTED_LIMIT),
            thousands(cut.total),
            file.display()
        )
    } else {
        cut.text
    };
    Ok((text, file))
}

/// What `find` prints of a full snapshot: the matching lines with their ancestors; past
/// [`FIND_MATCHES`], the whole snapshot is written and its path said.
fn found(
    yaml: &str,
    wanted: &str,
    files: Option<&Path>,
) -> Result<(String, Option<PathBuf>), ApiError> {
    let found = sh1ft_browser::find::matches(yaml, wanted, FIND_MATCHES);
    if found.shown == 0 {
        let wanted = text::clean(wanted).replace('\n', " ");
        return Ok((format!("No element matches \"{wanted}\""), None));
    }
    let text = text::clean(found.text.trim_end_matches('\n')).into_owned();
    if found.more == 0 {
        return Ok((text, None));
    }
    let name = |n: u64| format!("snapshot-r{n}.yml");
    let file = write_new(files, &name, text::clean(yaml).as_bytes())?;
    let more = match found.more {
        1 => "1 more match".to_owned(),
        n => format!("{n} more matches"),
    };
    Ok((format!("{text}\n{more} in {}", file.display()), Some(file)))
}

/// What `eval` prints of a value: all of it up to [`VALUE_LIMIT`] characters, else where it
/// was written, `eval-<n>.json` in `files`.
fn value_of(value: &str, files: Option<&Path>) -> Result<(String, Option<PathBuf>), ApiError> {
    let clean = text::clean(value);
    let total = clean.chars().count();
    if total <= VALUE_LIMIT {
        return Ok((clean.into_owned(), None));
    }
    let name = |n: u64| format!("eval-{n}.json");
    let file = write_new(files, &name, clean.as_bytes())?;
    let text = format!(
        "Value of {} characters: the whole of it is in {}",
        thousands(total),
        file.display()
    );
    Ok((text, Some(file)))
}

/// `error` as the API reports it; a `stale_ref` carries the page's current full snapshot in
/// its detail, cut and written like any snapshot, taken before `deadline`.
async fn stale_or(
    error: BrowserError,
    browser: &Browser,
    deadline: Instant,
    files: Option<&Path>,
) -> ApiError {
    let stale = matches!(error, BrowserError::StaleRef { .. });
    let mut reported = api_error_of(error);
    if !stale {
        return reported;
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let snapshot = browser.page().snapshot(None, None, left).await;
    reported.detail = Some(match snapshot {
        Ok(yaml) => match print_snapshot(&yaml, "", None, files) {
            Ok((text, file)) => format!("{text}\nFile: {}", file.display()),
            Err(error) => format!("the new snapshot could not be written: {}", error.message),
        },
        Err(error) => format!("no new snapshot: {error}"),
    });
    reported
}

/// `n` with a comma every three digits, as the spec prints sizes: `312,410`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// An element's label as a file name's part: `e5`, `f1e4`, `element`; anything else of it
/// dropped, so a label never names a folder.
fn file_label(label: &str) -> String {
    let kept: String = label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(32)
        .collect();
    if kept.is_empty() {
        "element".to_owned()
    } else {
        kept
    }
}

/// The wire's twin of the record's counts.
pub(super) fn bug_counts(new: NewCounts) -> BugCounts {
    BugCounts {
        console_errors: new.console_errors,
        console_warnings: new.console_warnings,
        exceptions: new.exceptions,
        failed_requests: new.failed_requests,
        dialogs: new.dialogs,
    }
}

/// `error` with the bug line at the end of its detail, when something is new.
pub(super) fn with_bug_line(mut error: ApiError, new: BugCounts) -> ApiError {
    if let Some(line) = new.line() {
        error.detail = Some(match error.detail.take() {
            Some(detail) => format!("{detail}\n{line}"),
            None => line,
        });
    }
    error
}

/// Refuses `path` unless its parent folder exists: no folder is ever created for it.
fn writable_parent(path: &Path) -> Result<(), ApiError> {
    match path.parent() {
        Some(parent) if parent.is_dir() => Ok(()),
        _ => Err(ApiError {
            code: ErrorCode::BadRequest,
            message: format!(
                "{}: its folder does not exist, and sh1ft creates none",
                path.display()
            ),
            detail: None,
        }),
    }
}

/// Writes `bytes` to `path`, created private (0600) or replacing a file there; a symlink is
/// refused, never followed.
pub(super) fn write_file(path: &Path, bytes: &[u8]) -> Result<PathBuf, ApiError> {
    fleet::write_no_follow(path, bytes).map_err(|error| match error.kind() {
        std::io::ErrorKind::InvalidInput => ApiError {
            code: ErrorCode::BadRequest,
            message: format!("{}: {error}", path.display()),
            detail: None,
        },
        _ => file_error(path, &error),
    })?;
    Ok(path.to_path_buf())
}

/// Writes `bytes` as `name(n)` in `files`, `n` the first number free ([`write_numbered`]).
fn write_new(
    files: Option<&Path>,
    name: &dyn Fn(u64) -> String,
    bytes: &[u8],
) -> Result<PathBuf, ApiError> {
    let files = files_folder(files)?;
    write_numbered(files, name, bytes).map_err(|error| file_error(files, &error))
}

/// The task's files folder, made private.
fn files_folder(files: Option<&Path>) -> Result<&Path, ApiError> {
    let Some(files) = files else {
        return Err(ApiError {
            code: ErrorCode::Internal,
            message: "this window has no run folder".into(),
            detail: None,
        });
    };
    fleet::prepare(files).map_err(api_error_of)?;
    Ok(files)
}

/// Writes `png` as `screenshot-<n>[-full].png` in `files`, `n` the first number no screenshot
/// of the task has, private (0600) as the task's other files: an existing file is never
/// replaced.
fn write_new_screenshot(
    files: Option<&Path>,
    full_page: bool,
    png: &[u8],
) -> Result<PathBuf, ApiError> {
    let files = files_folder(files)?;
    let suffix = if full_page { "-full" } else { "" };
    let name = |n: u64, suffix: &str| files.join(format!("screenshot-{n}{suffix}.png"));
    let mut n = 1;
    loop {
        let taken = name(n, "").exists() || name(n, "-full").exists();
        if !taken {
            let path = name(n, suffix);
            match std::fs::File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(mut out) => {
                    out.write_all(png)
                        .map_err(|error| file_error(&path, &error))?;
                    return Ok(path);
                }
                // Taken meanwhile by another command of the task: the next number.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(file_error(&path, &error)),
            }
        }
        n += 1;
    }
}

fn file_error(path: &Path, error: &std::io::Error) -> ApiError {
    ApiError {
        code: ErrorCode::Internal,
        message: format!("could not write {}: {error}", path.display()),
        detail: None,
    }
}

/// A browser error as the API reports it, its message kept: each kind the agent can act on
/// has its code, a refusal (a navigation replaced by a later one, no previous page) is a bad
/// request, anything else is internal. A `strict_mode` lists the elements in its detail.
pub(super) fn api_error_of(error: BrowserError) -> ApiError {
    let message = error.to_string();
    let (code, detail) = match error {
        BrowserError::OwnerHasControl => (ErrorCode::OwnerHasControl, None),
        BrowserError::Closed => (ErrorCode::BrowserClosed, None),
        BrowserError::Refused(_) => (ErrorCode::BadRequest, None),
        BrowserError::StaleRef { .. } => (ErrorCode::StaleRef, None),
        BrowserError::NoMatch { .. } => (ErrorCode::NoMatch, None),
        BrowserError::StrictMode { detail, .. } => (ErrorCode::StrictMode, Some(detail)),
        BrowserError::Eval(_) => (ErrorCode::EvalError, None),
        BrowserError::UnknownRequest { .. } => (ErrorCode::UnknownRequest, None),
        BrowserError::NoBrowser => (ErrorCode::NoBrowser, None),
        BrowserError::Protocol { .. }
        | BrowserError::Navigated
        | BrowserError::Timeout(_)
        | BrowserError::Launch(_)
        | BrowserError::Navigation { .. } => (ErrorCode::Internal, None),
    };
    ApiError {
        code,
        message,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console() -> BrowserCommand {
        BrowserCommand::Console {
            level: None,
            all: false,
            clear: false,
        }
    }

    fn requests() -> BrowserCommand {
        BrowserCommand::Requests {
            filter: None,
            static_too: false,
            all: false,
            clear: false,
        }
    }

    fn snapshot() -> BrowserCommand {
        BrowserCommand::Snapshot {
            target: None,
            depth: None,
            filename: None,
        }
    }

    fn eval() -> BrowserCommand {
        BrowserCommand::Eval {
            js: "document.title".into(),
            target: None,
        }
    }

    /// Agents read this message: one sentence, the command to run quoted whole.
    #[test]
    fn no_browser_reads_as_one_sentence() {
        let error = no_browser();
        assert_eq!(error.code, ErrorCode::NoBrowser);
        assert_eq!(
            error.message,
            "this task has no browser: open a page first with 'sh1ft browser open <url>'"
        );
    }

    #[test]
    fn log_readers_never_start_a_browser() {
        for reader in [console(), requests(), BrowserCommand::Request { n: 1 }] {
            assert!(!rules(&reader).starts_browser, "{reader:?}");
            assert!(!rules(&reader).thumbnail, "{reader:?}");
        }
        let element = BrowserCommand::Screenshot {
            full_page: false,
            filename: None,
            target: Some("e5".into()),
        };
        let find = BrowserCommand::Find { text: "x".into() };
        for page in [snapshot(), find, eval(), element] {
            assert!(rules(&page).starts_browser, "{page:?}");
            assert!(rules(&page).thumbnail, "{page:?}");
        }
    }

    /// The decision `run_command` takes before touching the page.
    #[test]
    fn eval_is_refused_under_control_snapshot_is_not() {
        let refused = refused_now(&eval(), Control::Owner).expect("refused");
        assert_eq!(refused.code, ErrorCode::OwnerHasControl);
        assert!(refused_now(&eval(), Control::Shared).is_none());
        assert!(refused_now(&snapshot(), Control::Owner).is_none());
        assert!(rules(&eval()).refused_under_control);
        let reads = [
            snapshot(),
            BrowserCommand::Find { text: "x".into() },
            BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: Some("e5".into()),
            },
            console(),
            requests(),
            BrowserCommand::Request { n: 1 },
        ];
        for read in reads {
            assert!(!rules(&read).refused_under_control, "{read:?}");
        }
    }

    #[test]
    fn log_readers_do_not_count_as_use() {
        for reader in [console(), requests(), BrowserCommand::Request { n: 1 }] {
            assert!(!rules(&reader).counts_as_use, "{reader:?}");
        }
        for page in [snapshot(), eval(), BrowserCommand::Reload] {
            assert!(rules(&page).counts_as_use, "{page:?}");
        }
    }

    #[test]
    fn step_2_errors_have_their_codes() {
        let cases = [
            (
                BrowserError::StaleRef {
                    reference: "e5".into(),
                },
                ErrorCode::StaleRef,
            ),
            (
                BrowserError::NoMatch {
                    target: "#x".into(),
                    hint: None,
                },
                ErrorCode::NoMatch,
            ),
            (BrowserError::Eval("x".into()), ErrorCode::EvalError),
            (
                BrowserError::UnknownRequest {
                    asked: 3,
                    kept: None,
                },
                ErrorCode::UnknownRequest,
            ),
            (BrowserError::NoBrowser, ErrorCode::NoBrowser),
        ];
        for (error, code) in cases {
            let reported = api_error_of(error);
            assert_eq!(reported.code, code);
            assert_eq!(reported.detail, None);
        }
        let strict = api_error_of(BrowserError::StrictMode {
            target: "button".into(),
            count: 2,
            detail: "1) <button>Réserver</button>\n2) <button>Annuler</button>".into(),
        });
        assert_eq!(strict.code, ErrorCode::StrictMode);
        assert_eq!(strict.message, "button matches 2 elements");
        assert!(strict.detail.unwrap().contains("2) <button>Annuler"));
    }

    #[test]
    fn the_bug_line_ends_a_failure_detail() {
        let new = BugCounts {
            failed_requests: 1,
            ..BugCounts::default()
        };
        let error = with_bug_line(api_error_of(BrowserError::Eval("x".into())), new);
        assert_eq!(
            error.detail.as_deref(),
            Some("New since last command: 1 failed request (run sh1ft browser requests)")
        );
        let strict = api_error_of(BrowserError::StrictMode {
            target: "a".into(),
            count: 2,
            detail: "1) <a>".into(),
        });
        let error = with_bug_line(strict, new);
        assert!(
            error
                .detail
                .unwrap()
                .starts_with("1) <a>\nNew since last command")
        );
        let quiet = with_bug_line(api_error_of(BrowserError::Closed), BugCounts::default());
        assert_eq!(quiet.detail, None);
    }

    /// A long snapshot is printed to its limit, the file holding all of it, escaped.
    #[test]
    fn a_long_snapshot_is_cut_and_written_whole() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        let line = format!("- text: Brumelonde{}\u{202e}\n", "é".repeat(90));
        let yaml = line.repeat(1_000);
        let (text, file) = print_snapshot(&yaml, "", None, Some(&files)).unwrap();
        assert_eq!(file, files.join("snapshot-r1.yml"));
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(!written.contains('\u{202e}'));
        assert!(written.contains("\\u{202e}"));
        assert!(text.chars().count() < PRINTED_LIMIT + 300, "{}", text.len());
        assert!(
            text.contains("Snapshot cut at 40,000 of 117,000 characters"),
            "{text}"
        );
        assert!(text.contains(&file.display().to_string()));
        let (part, second) = print_snapshot("- button", "-part", None, Some(&files)).unwrap();
        assert_eq!(part, "- button");
        assert_eq!(second, files.join("snapshot-r1-part.yml"));
    }

    #[test]
    fn find_writes_the_snapshot_only_when_matches_are_cut() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        let few = "- list:\n  - listitem: Chambre 1\n  - listitem: Suite\n";
        let (text, file) = found(few, "chambre", Some(&files)).unwrap();
        assert_eq!(text, "- list:\n  - listitem: Chambre 1");
        assert_eq!(file, None);
        assert!(!files.exists(), "nothing written");
        let many: String = (1..=62)
            .map(|n| format!("- listitem: Chambre {n}\n"))
            .collect();
        let (text, file) = found(&many, "chambre", Some(&files)).unwrap();
        let file = file.unwrap();
        assert!(
            text.ends_with(&format!("12 more matches in {}", file.display())),
            "{text}"
        );
        let (none, file) = found(few, "Spa\u{7}", Some(&files)).unwrap();
        assert_eq!(none, "No element matches \"Spa\\u{7}\"");
        assert_eq!(file, None);
    }

    #[test]
    fn a_long_value_goes_to_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        let (text, file) = value_of("\"Brumelonde\u{7}\"", Some(&files)).unwrap();
        assert_eq!(text, "\"Brumelonde\\u{7}\"");
        assert_eq!(file, None);
        let long = format!("\"{}\"", "é".repeat(VALUE_LIMIT));
        let (text, file) = value_of(&long, Some(&files)).unwrap();
        let file = file.unwrap();
        assert_eq!(file, files.join("eval-1.json"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), long);
        assert_eq!(
            text,
            format!(
                "Value of 20,002 characters: the whole of it is in {}",
                file.display()
            )
        );
    }

    #[test]
    fn sizes_read_with_commas() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(40_000), "40,000");
        assert_eq!(thousands(312_410), "312,410");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn a_label_never_names_a_folder() {
        assert_eq!(file_label("e5"), "e5");
        assert_eq!(file_label("f1e4"), "f1e4");
        assert_eq!(file_label("../../x"), "x");
        assert_eq!(file_label("/"), "element");
    }

    /// A `--filename` that is a symlink is refused, its target left as it was: an agent
    /// cannot have a screenshot land on a file it points at.
    #[test]
    fn a_screenshot_never_follows_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("zshrc");
        std::fs::write(&target, "export PATH").unwrap();
        let shot = dir.path().join("shot.png");
        std::os::unix::fs::symlink(&target, &shot).unwrap();
        let error = write_file(&shot, b"png").unwrap_err();
        assert_eq!(error.code, ErrorCode::BadRequest, "{}", error.message);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "export PATH");
        let plain = dir.path().join("plain.png");
        std::fs::write(&plain, "old").unwrap();
        assert_eq!(write_file(&plain, b"png").unwrap(), plain);
        assert_eq!(std::fs::read(&plain).unwrap(), b"png");
    }

    /// A `--filename` file is created private, as the task's own files, whatever the umask; a
    /// file already there keeps the mode its owner gave it.
    #[test]
    fn a_new_filename_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        write_file(&shot, b"png").unwrap();
        assert_eq!(mode(&shot), 0o600);
        let shared = dir.path().join("shared.png");
        std::fs::write(&shared, "old").unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_file(&shared, b"png").unwrap();
        assert_eq!(mode(&shared), 0o644);
    }

    /// A numbered screenshot in the task's files is private (0600) whatever the umask, as the
    /// task's other files are, and never replaces a file there.
    #[test]
    fn a_numbered_screenshot_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("files");
        let first = write_new_screenshot(Some(&files), false, b"png").unwrap();
        let full = write_new_screenshot(Some(&files), true, b"png").unwrap();
        assert_eq!(first, files.join("screenshot-1.png"));
        assert_eq!(full, files.join("screenshot-2-full.png"));
        assert_eq!(mode(&first), 0o600);
        assert_eq!(mode(&full), 0o600);
    }

    fn page_event(method: &str, params: serde_json::Value) -> sh1ft_browser::Event {
        sh1ft_browser::Event {
            session: Some("page".into()),
            method: method.into(),
            params,
        }
    }

    /// A bug chip's panel holds the console's errors, or the request as `request <n>` prints
    /// it, escaped as an answer is; without logs, it says so.
    #[test]
    fn a_bug_panel_reads_the_console_errors_or_the_request() {
        use sh1ft_browser::Recorder;
        let dir = tempfile::tempdir().unwrap();
        let record = Arc::new(TaskRecord::open(dir.path().join("counters.json")));
        for (kind, text) in [
            ("log", "Hôtel Brumelonde chargé"),
            ("error", "rooms is undefined\u{1b}[2J\u{202e}"),
        ] {
            record.record(&page_event(
                "Runtime.consoleAPICalled",
                serde_json::json!({"type": kind, "args": [{"type": "string", "value": text}]}),
            ));
        }
        record.record(&page_event(
            "Log.entryAdded",
            serde_json::json!({"entry": {"source": "network", "level": "error",
                "text": "Failed to load resource: the server responded with a status of 500"}}),
        ));
        record.record(&page_event(
            "Network.requestWillBeSent",
            serde_json::json!({"requestId": "r1", "loaderId": "L", "type": "Fetch",
                "request": {"url": "http://localhost:3000/api/session", "method": "POST",
                    "headers": {}}}),
        ));
        record.record(&page_event(
            "Network.responseReceived",
            serde_json::json!({"requestId": "r1", "response": {"status": 500, "headers": {}}}),
        ));
        let read = |chip: BugChip| smol::block_on(bug_text(Some(record.clone()), None, &chip));
        let console = read(BugChip::Console { errors: 1 });
        assert!(console.starts_with("[error] "), "{console}");
        assert!(
            console.ends_with("rooms is undefined\\u{1b}[2J\\u{202e}"),
            "{console}"
        );
        assert!(!console.contains("chargé"), "errors only: {console}");
        assert!(
            !console.contains("Failed to load resource"),
            "the request has its own chip: {console}"
        );
        assert_eq!(console.lines().count(), 1, "{console}");
        let request = read(BugChip::Request {
            n: 1,
            status: Some(500),
            path: "/api/session".into(),
        });
        assert!(
            request.starts_with("1 POST http://localhost:3000/api/session\nStatus: 500"),
            "{request}"
        );
        let gone = read(BugChip::Request {
            n: 9,
            status: None,
            path: "/".into(),
        });
        assert_eq!(gone, "unknown request 9 (kept: 1 to 1)");
        let ended = smol::block_on(bug_text(None, None, &BugChip::Console { errors: 1 }));
        assert_eq!(ended, "This task's browser keeps no logs anymore.");
    }
}
