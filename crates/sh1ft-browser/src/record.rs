//! What a task keeps across its browsers: the logs, which end with the browser, and the
//! counters, which live as long as the task and outlive sh1ft itself in `counters.json`.

use crate::logs::{ConsoleLog, Logs, RequestEntry};
use crate::{BrowserError, Event, Recorder, fleet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// A counters file larger than this is not ours (ours is two numbers): read as zeros.
const COUNTERS_LIMIT: u64 = 4 * 1024;

/// What happened since the task's previous `take_new`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct NewCounts {
    pub console_errors: u32,
    pub console_warnings: u32,
    pub exceptions: u32,
    pub failed_requests: u32,
    pub dialogs: u32,
}

impl NewCounts {
    pub fn is_zero(&self) -> bool {
        *self == NewCounts::default()
    }
}

/// What `counters.json` holds: the frame sequence given last (0 is the main frame) and the
/// highest reference number given in any frame. Two numbers, so the file stays a few bytes
/// however many frames the task meets, and always rereads whole.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
struct Saved {
    frame_seq: u32,
    highest: u64,
}

/// The counters of this run: per frame sequence while it runs; a frame not raised in this run
/// starts above everything an earlier run gave, `saved.highest`.
#[derive(Debug, Default)]
struct Counters {
    saved: Saved,
    base: u64,
    refs: BTreeMap<u32, u64>,
}

/// One per task, handed to each `Browser::start` of the task. The CDP reader appends to the
/// logs under their own mutex, held for one append; the counters' file is written under the
/// counters' mutex only, never from the reader.
pub struct TaskRecord {
    path: PathBuf,
    logs: Mutex<Logs>,
    counters: Mutex<Counters>,
    /// Why the counters' file could not be written last, until someone takes it.
    unsaved: Mutex<Option<String>>,
}

impl TaskRecord {
    /// A record whose counters start from `counters` (`fleet::counters_path`); a file missing,
    /// unreadable or not ours means zeros.
    pub fn open(counters: PathBuf) -> TaskRecord {
        let saved = read_counters(&counters).unwrap_or_default();
        TaskRecord {
            path: counters,
            logs: Mutex::default(),
            counters: Mutex::new(Counters {
                saved,
                base: saved.highest,
                refs: BTreeMap::new(),
            }),
            unsaved: Mutex::default(),
        }
    }

    /// The page's session: the main frame's `Page.frameNavigated` on it is the navigation mark.
    pub(crate) fn set_main_session(&self, session: &str) {
        lock(&self.logs).set_main_session(session);
    }

    /// The sequence of a frame used for the first time: 1, 2, ... (0 is the main frame).
    pub fn next_frame_seq(&self) -> u32 {
        let mut counters = lock(&self.counters);
        counters.saved.frame_seq += 1;
        self.save(counters.saved);
        counters.saved.frame_seq
    }

    /// The number above which frame `seq` may hand out references: the highest it gave in this
    /// run, else the highest any frame gave in an earlier run (0 for a new task).
    pub fn ref_floor(&self, seq: u32) -> u64 {
        lock(&self.counters).floor(seq)
    }

    /// Raises frame `seq`'s floor to `highest`; writes the file only when the task's highest
    /// rises. A file that cannot be written leaves the floor raised for this run.
    pub fn raise(&self, seq: u32, highest: u64) {
        let mut counters = lock(&self.counters);
        if highest <= counters.floor(seq) {
            return;
        }
        counters.refs.insert(seq, highest);
        if highest > counters.saved.highest {
            counters.saved.highest = highest;
            self.save(counters.saved);
        }
    }

    /// Writes `saved`, keeping why it failed for [`TaskRecord::take_unsaved`]. Called under the
    /// counters' mutex, so the file follows the numbers in order.
    fn save(&self, saved: Saved) {
        if let Err(error) = write_counters(&self.path, saved) {
            *lock(&self.unsaved) = Some(format!("{}: {error}", self.path.display()));
        }
    }

    /// Why the counters' file could not be written since the previous call, if it could not:
    /// the numbers stay raised for this run, but a run after a crash of sh1ft could hand out a
    /// reference an agent still holds.
    pub fn take_unsaved(&self) -> Option<String> {
        lock(&self.unsaved).take()
    }

    /// Bug counts since the previous call.
    pub fn take_new(&self) -> NewCounts {
        std::mem::take(&mut lock(&self.logs).new)
    }

    /// Page dialogs dismissed.
    pub fn record_dialogs(&self, n: u32) {
        let mut logs = lock(&self.logs);
        logs.new.dialogs = logs.new.dialogs.saturating_add(n);
    }

    /// The owner takes the page or gives it back: the bodies of requests sent meanwhile are
    /// never read back (`detail::request_detail`).
    pub(crate) fn set_owner_control(&self, owner: bool) {
        lock(&self.logs).set_owner_control(owner);
    }

    /// A new page of the task starts shared.
    pub(crate) fn reset_owner_control(&self) {
        lock(&self.logs).reset_owner_control();
    }

    /// Errors and failed requests since the last navigation of the main frame.
    pub fn page_bugs(&self) -> u32 {
        lock(&self.logs).page_bugs()
    }

    /// Failed requests since the last navigation of the main frame, newest last.
    pub fn bug_requests(&self) -> Vec<RequestEntry> {
        lock(&self.logs).bug_requests()
    }

    /// The console as kept, with the navigation marks.
    pub fn console(&self) -> ConsoleLog {
        lock(&self.logs).console()
    }

    /// The requests since the last navigation of the main frame, or every one kept with `all`.
    pub fn requests(&self, all: bool) -> Vec<RequestEntry> {
        lock(&self.logs).requests(all)
    }

    pub fn request_entry(&self, n: u64) -> Result<RequestEntry, BrowserError> {
        let logs = lock(&self.logs);
        logs.request_entry(n)
            .ok_or_else(|| BrowserError::UnknownRequest {
                asked: n,
                kept: logs.kept_range(),
            })
    }

    /// Empties the console log of the entries numbered below `upto`, the ones a command read.
    pub(crate) fn clear_console(&self, upto: u64) {
        lock(&self.logs).clear_console(upto);
    }

    /// Empties the request log up to request `last`.
    pub(crate) fn clear_requests(&self, last: u64) {
        lock(&self.logs).clear_requests(last);
    }

    /// The browser's end (close, pane close, task close, quit): the logs and marks go, the
    /// counters stay.
    pub fn end_logs(&self) {
        lock(&self.logs).end();
    }

    /// Whether no browser writes to the logs: none started on this record yet, or its end
    /// came (`end_logs`). A crash or an idle stop leaves them as they were.
    pub fn logs_ended(&self) -> bool {
        !lock(&self.logs).live()
    }
}

impl Counters {
    fn floor(&self, seq: u32) -> u64 {
        self.refs.get(&seq).copied().unwrap_or(self.base)
    }
}

impl Recorder for TaskRecord {
    fn record(&self, event: &Event) {
        lock(&self.logs).observe(event);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read_counters(path: &Path) -> Option<Saved> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut text = String::new();
    file.take(COUNTERS_LIMIT).read_to_string(&mut text).ok()?;
    serde_json::from_str(&text).ok()
}

/// Writes the whole file to a temp name of its own, then renames it over `path`: a reader sees
/// the old file or the new one, never a part. A symlink at `path` is left as it is, and said.
fn write_counters(path: &Path, counters: Saved) -> io::Result<()> {
    static TEMP: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no parent folder"))?;
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if is_link {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "is a symlink, never written through",
        ));
    }
    fleet::prepare(dir).map_err(|error| io::Error::other(error.to_string()))?;
    let bytes = serde_json::to_vec(&counters)?;
    let temp = dir.join(format!(
        ".counters-{}-{}.tmp",
        std::process::id(),
        TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let written =
        fleet::write_private_no_follow(&temp, &bytes).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logs::tests::{PAGE, console, event, navigated, sent, urls};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    /// A folder of this test under target/, emptied first.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sh1ft-browser-tests")
            .join(format!("record-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn record(name: &str) -> (TaskRecord, PathBuf) {
        let dir = scratch(name);
        let record = TaskRecord::open(dir.join("counters.json"));
        record.set_main_session(PAGE);
        (record, dir)
    }

    fn failed(record: &TaskRecord, id: &str, canceled: bool) {
        record.record(&event(
            PAGE,
            "Network.loadingFailed",
            json!({"requestId": id, "errorText": "net::ERR_ABORTED", "canceled": canceled}),
        ));
    }

    fn status(record: &TaskRecord, id: &str, status: u16) {
        record.record(&event(
            PAGE,
            "Network.responseReceived",
            json!({"requestId": id, "type": "Fetch",
                "response": {"status": status, "headers": {}, "mimeType": "application/json"}}),
        ));
    }

    fn logs(record: &TaskRecord) -> MutexGuard<'_, Logs> {
        lock(&record.logs)
    }

    #[test]
    fn counts_are_since_the_last_take() {
        let (record, dir) = record("take");
        console(&mut logs(&record), "error", "Brumelonde: erreur");
        console(&mut logs(&record), "warning", "Brumelonde: attention");
        console(&mut logs(&record), "log", "Brumelonde: info");
        record.record(&event(
            PAGE,
            "Runtime.exceptionThrown",
            json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: x"}}}),
        ));
        sent(
            &mut logs(&record),
            "1",
            "L",
            "http://127.0.0.1/api/bookings",
            "Fetch",
        );
        status(&record, "1", 500);
        record.record(&event(
            PAGE,
            "Network.loadingFinished",
            json!({"requestId": "1", "encodedDataLength": 312}),
        ));
        record.record_dialogs(2);
        let counts = record.take_new();
        assert_eq!(
            counts,
            NewCounts {
                console_errors: 1,
                console_warnings: 1,
                exceptions: 1,
                failed_requests: 1,
                dialogs: 2,
            }
        );
        assert!(!counts.is_zero());
        assert!(record.take_new().is_zero());
        console(&mut logs(&record), "error", "Brumelonde: encore");
        assert_eq!(record.take_new().console_errors, 1);
        assert_eq!(
            serde_json::to_value(counts).expect("json"),
            json!({"console_errors": 1, "console_warnings": 1, "exceptions": 1,
                "failed_requests": 1, "dialogs": 2})
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn network_log_entries_are_not_counted() {
        let (record, dir) = record("network");
        record.record(&event(
            PAGE,
            "Log.entryAdded",
            json!({"entry": {"source": "network", "level": "error",
                "text": "Failed to load resource: 404", "url": "http://127.0.0.1/a.png"}}),
        ));
        record.record(&event(
            PAGE,
            "Log.entryAdded",
            json!({"entry": {"source": "security", "level": "error", "text": "CSP"}}),
        ));
        let console = record.console();
        assert_eq!(console.entries.len(), 2, "both listed");
        assert!(console.entries[0].from_network);
        assert_eq!(
            console.entries[0].source.as_deref(),
            Some("http://127.0.0.1/a.png")
        );
        assert_eq!(record.take_new().console_errors, 1);
        assert_eq!(record.page_bugs(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_canceled_request_is_not_a_bug() {
        let (record, dir) = record("canceled");
        sent(&mut logs(&record), "1", "L", "http://127.0.0.1/a", "Fetch");
        sent(&mut logs(&record), "2", "L", "http://127.0.0.1/b", "Fetch");
        sent(&mut logs(&record), "3", "L", "http://127.0.0.1/c", "Fetch");
        failed(&record, "1", true);
        failed(&record, "2", false);
        status(&record, "3", 404);
        // A failure after a 404 is the same failed request.
        failed(&record, "3", false);
        assert_eq!(record.take_new().failed_requests, 2);
        assert_eq!(
            urls(&record.bug_requests()),
            ["http://127.0.0.1/b", "http://127.0.0.1/c"]
        );
        assert_eq!(record.page_bugs(), 2);
        // A new document: the old ones are no longer the page's.
        navigated(&mut logs(&record), "M", "http://127.0.0.1/");
        assert_eq!(record.page_bugs(), 0);
        assert!(record.bug_requests().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unknown_request_says_the_kept_range() {
        let (record, dir) = record("unknown");
        assert_eq!(
            record.request_entry(3),
            Err(BrowserError::UnknownRequest {
                asked: 3,
                kept: None
            })
        );
        sent(&mut logs(&record), "1", "L", "http://127.0.0.1/a", "Fetch");
        let error = record.request_entry(3).expect_err("not kept");
        assert_eq!(error.to_string(), "unknown request 3 (kept: 1 to 1)");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn counters_survive_a_new_record() {
        let (record, dir) = record("survive");
        let path = dir.join("counters.json");
        assert_eq!(record.next_frame_seq(), 1);
        assert_eq!(record.next_frame_seq(), 2);
        record.raise(0, 40);
        record.raise(2, 7);
        record.raise(0, 12);
        assert_eq!(record.ref_floor(0), 40);
        assert_eq!(record.ref_floor(2), 7, "per frame while it runs");
        assert_eq!(record.ref_floor(1), 0);
        // A new record starts every frame above all an earlier run gave.
        let again = TaskRecord::open(path.clone());
        assert_eq!(again.ref_floor(0), 40);
        assert_eq!(again.ref_floor(2), 40);
        assert_eq!(again.ref_floor(9), 40);
        assert_eq!(again.next_frame_seq(), 3);
        again.raise(2, 41);
        assert_eq!(again.ref_floor(2), 41);
        assert_eq!(again.ref_floor(0), 40);
        // A file that is not ours reads as zeros.
        std::fs::write(&path, "pas du JSON").expect("write");
        assert_eq!(TaskRecord::open(path).ref_floor(0), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_counter_file_is_private() {
        let (record, dir) = record("private");
        let path = dir.join("counters.json");
        std::fs::write(&path, "{}").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("0644");
        record.raise(0, 5);
        let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let target = dir.join("ailleurs.json");
        std::fs::write(&target, "Brumelonde").expect("target");
        std::fs::remove_file(&path).expect("remove");
        std::os::unix::fs::symlink(&target, &path).expect("symlink");
        record.raise(0, 9);
        assert_eq!(
            std::fs::read_to_string(&target).expect("target"),
            "Brumelonde"
        );
        let link = std::fs::symlink_metadata(&path).expect("link");
        assert!(link.file_type().is_symlink(), "the link is left as it is");
        assert_eq!(record.ref_floor(0), 9, "still raised for this run");
        let unsaved = record.take_unsaved().expect("the failed write is said");
        assert!(unsaved.contains("symlink"), "{unsaved}");
        assert_eq!(record.take_unsaved(), None, "said once");
        // Nor is it read through.
        std::fs::write(&target, r#"{"frame_seq": 4, "highest": 99}"#).expect("target");
        assert_eq!(TaskRecord::open(path).ref_floor(0), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A counters file that cannot be written is said, once, and the numbers still rise.
    #[test]
    fn a_failed_counters_write_is_said() {
        let (record, dir) = record("unsaved");
        record.raise(0, 3);
        assert_eq!(record.take_unsaved(), None, "written");
        // The task's folder becomes a file: nothing can be written under it.
        let blocked = dir.join("blocked");
        std::fs::write(&blocked, "Brumelonde").expect("file");
        let record = TaskRecord::open(blocked.join("counters.json"));
        assert_eq!(record.next_frame_seq(), 1);
        record.raise(1, 8);
        assert_eq!(record.ref_floor(1), 8);
        let unsaved = record.take_unsaved().expect("said");
        assert!(unsaved.contains("counters.json"), "{unsaved}");
        assert_eq!(record.take_unsaved(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The logs are live from a browser's start to its end; a new record has none.
    #[test]
    fn logs_end_with_the_browser() {
        let dir = scratch("live");
        let record = TaskRecord::open(dir.join("counters.json"));
        assert!(record.logs_ended(), "no browser started yet");
        record.set_main_session(PAGE);
        assert!(!record.logs_ended());
        record.end_logs();
        assert!(record.logs_ended());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// However many frames a task meets, the file stays small and rereads whole: no reference
    /// number is handed out twice across records.
    #[test]
    fn a_task_with_many_frames_rereads_its_floors() {
        let (record, dir) = record("many");
        let path = dir.join("counters.json");
        let mut highest = 0;
        for i in 0..3_000_u64 {
            let seq = record.next_frame_seq();
            highest = 1_000_000 + i * 37;
            record.raise(seq, highest);
        }
        let size = std::fs::metadata(&path).expect("meta").len();
        assert!(size < 100, "{size} bytes");
        let again = TaskRecord::open(path);
        assert_eq!(again.ref_floor(0), highest);
        assert_eq!(again.ref_floor(3_000), highest);
        assert_eq!(again.next_frame_seq(), 3_001);
        let _ = std::fs::remove_dir_all(dir);
    }
}
