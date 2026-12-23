//! The task record: counters written whole under concurrent raises, and a console message
//! logged while the page parses, kept without any command asking for it.

mod support;

use sh1ft_browser::{Level, TaskRecord};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::{Profile, Server, start};

const TIMEOUT: Duration = Duration::from_secs(10);
const THREADS: u64 = 16;
const HIGHEST: u64 = 1_000;

/// A folder of this test under target/, emptied first.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/sh1ft-browser-tests")
        .join(format!("record-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

/// Review Focus 5: two panes of one task snapshot at once. Every number of 1..=1,000 is raised
/// once, by one of 16 threads, in a shuffled order: the file always parses and ends at 1,000.
/// Five rounds, each on a new file: a write that escapes the lock loses in most rounds.
#[test]
fn concurrent_raises_never_tear_the_file() {
    for round in 0..5 {
        raise_at_once(round);
    }
}

fn raise_at_once(round: u64) {
    let dir = scratch(&format!("concurrent-{round}"));
    let path = dir.join("counters.json");
    let record = Arc::new(TaskRecord::open(path.clone()));
    let threads: Vec<_> = (0..THREADS)
        .map(|thread| {
            let record = record.clone();
            std::thread::spawn(move || {
                let mut values: Vec<u64> =
                    (1..=HIGHEST).filter(|v| v % THREADS == thread).collect();
                // A xorshift shuffle: no crate for randomness.
                let mut state = (round * THREADS + thread) * 2_654_435_761 + 1;
                for i in (1..values.len()).rev() {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let j = usize::try_from(state % (i as u64 + 1)).expect("index");
                    values.swap(i, j);
                }
                for value in values {
                    record.raise(0, value);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("thread");
    }
    let text = std::fs::read_to_string(&path).expect("the counters file");
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("whole JSON");
    assert_eq!(parsed["highest"], HIGHEST, "round {round}: {text}");
    assert_eq!(TaskRecord::open(path).ref_floor(0), HIGHEST);
    let left: Vec<_> = std::fs::read_dir(&dir)
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(left, ["counters.json"], "no temp file is left");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_console_message_at_load_is_kept() {
    let profile = Profile::new("record-console");
    let server = Server::start();
    smol::block_on(async {
        let browser = start(&profile).await;
        let url = server.url("/console-load.html");
        browser.page().goto(&url, TIMEOUT).await.expect("goto");
        let record = browser.page().record();
        let console = record.console();
        let kept: Vec<_> = console
            .since_mark()
            .iter()
            .map(|entry| (entry.level, entry.text.lines().next(), entry.source.clone()))
            .collect();
        // The script's line 1 is the file's line 6; an error keeps its stack under its text.
        assert_eq!(
            kept,
            [(
                Level::Error,
                Some("Brumelonde: aucune chambre libre le 24"),
                Some(format!("{url}:6:17"))
            )]
        );
        assert_eq!(
            console.marks.last().map(|mark| mark.url.as_str()),
            Some(url.as_str())
        );
        let document = record.requests(false);
        assert_eq!(
            document.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
            [url.as_str()]
        );
        assert_eq!(document[0].status, Some(200));
        assert_eq!(record.take_new().console_errors, 1);
        browser.close().await;
    });
}
