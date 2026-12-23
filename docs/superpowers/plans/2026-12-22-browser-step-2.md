# Embedded browser, step 2 (seeing) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An agent reads its task's page through `sh1ft browser snapshot|find|console|requests|request|eval|screenshot <target>`, with Playwright's aria snapshot and references, a console and request log kept from the page's first byte, and a bug line on every answer; the owner sees the bug counts in the pane and the sidebar.

**Architecture:** Task 1 checks in the pinned Chromium the four CDP behaviors the design marks "verified in task 1" and measures the script's cost; it is a gate. Then the engine (`sh1ft-browser`) vendors Playwright's compiled injected script, runs it in an isolated world per frame, routes console and network events to per-task logs without loss, and grows snapshot, target resolution, `eval` and element screenshots (Phase B). The app (Phase C) keeps one `TaskRecord` per task, answers the new `browser.*` commands, prints the bug line, and draws the counts.

**Tech Stack:** Rust 2024, `smol` 2, GPUI 0.2.2, Chrome DevTools Protocol over `--remote-debugging-pipe`, ungoogled-chromium `159.0.8154.107-1.1`, `playwright-core` 1.66.1's injected script (Apache-2.0), `cargo xtask`.

**Spec:** `docs/superpowers/specs/2026-12-18-embedded-browser-design.md`. Read "Step 2 design" in full first; "Decided", "Look" (bug counts), "The command", "Snapshots", "Actionability" and "How we know it works as well as Playwright" are requirements of this plan too. Spike: `docs/spikes/04-playwright-injected-script.md`.

## Global Constraints

- Branch `feat/browser-seeing` off `main` once `docs/browser-step-2-design` is merged (else off that branch). Commits `type(scope): subject`, scope from `runtime`, `terminal`, `ui`, `context`, `deps`, `repo`, header 72 characters at most, no `!`, no `BREAKING CHANGE`, no `Co-Authored-By`.
- Before each commit the lead runs the three audits (code, security, performance) on the frozen staged diff; implementers never commit or audit.
- **No engine code before Task 1's gate is passed** (every check as the design assumes, script under 50 ms, snapshot of 5,000 rows under 1 s). A check that differs, or a cost above target, goes back to the owner with the design change it implies. **Gate passed on 2026-12-22** (spike 05): the owner moved the snapshot target from 500 ms to 1 s and put the certificate rule on page sessions only.
- No new crate dependency (spec "Dependencies for step 2"). `xtask` uses `curl`, `shasum`, `tar` only. No Node anywhere in the repo or the build.
- Playwright 1.66.1 runs only in the scratchpad (`npx playwright@1.66.1`, Node is on this machine), to check a parity case by hand; each parity test states that outcome in a comment `// Playwright 1.66.1: <what it printed or did>`.
- Every call into the injected script lives in `crates/sh1ft-browser/src/inject.rs`. Nothing else names a method of the script.
- Every CDP call a step 2 command sends takes the queue's agent slot only while it is sent, never while its reply or a state is awaited (`queue.rs` rule). `eval` also checks control (`owner_has_control`); `snapshot`, `find`, `screenshot <target>`, `console`, `requests`, `request` do not.
- Every page-derived text printed or written as a text file goes through `sh1ft_api::text::clean` (C0/C1 controls except `\n` and `\t`, and Unicode category Cf, become `\u{..}`), applied by the app (`browser_commands.rs`) to each whole block and the `Page:` line before answering or writing; the engine returns raw text. `--json` output escapes the same characters as `\uXXXX` after serialization (`sh1ft_api::text::escape_json`, in the CLI). Response bodies written to `response-<n>.<ext>` stay raw bytes. `sh1ft-browser` never depends on `sh1ft-api` (the engine knows nothing of the API).
- Every file goes through `fleet::write_no_follow`; numbered files (`snapshot-r<n>.yml`, `snapshot-r<n>-part.yml`, `eval-<n>.json`, `response-<n>.<ext>`, `screenshot-<n>-<ref>.png`) take the first free number with `create_new`.
- Limits, verbatim from the spec: snapshot, `console`, `requests` printed up to 40,000 characters; a body or an `eval` value up to 20,000; console ring 1,000 entries, text 2,000 characters, 5 stack frames, URL 500; request ring 500, URL 4,096, headers 16 KB per request, header value printed up to 2,000; `find` 50 matches; `Network.enable` with `maxTotalBufferSize` 50 MB and `maxResourceBufferSize` 10 MB.
- Secrets: `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie` values print as `<hidden, N characters>`; sensitive inputs print `<hidden, N characters>` (spec "Passwords are hidden"). Nothing else is masked.
- `crates/sh1ft-cli/src/context.md` stays under 2000 characters (test `context_prints_the_text_in_a_pane`).
- Do not edit `repos/` except to add `repos/playwright` in Task 2. No `unwrap` outside tests, no debug output, no unused code.
- Workspace check after every task: `PATH="$(brew --prefix zig@0.15)/bin:$PATH" cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` green.
- Fixture pages and test data use invented names (Hôtel Brumelonde). The test server binds `127.0.0.1`; `localhost` on the same port is the cross-origin site (site isolation puts it in its own target).
- Docs move with the code (AGENTS.md): each task updates the doc page its change touches.

## Review Focus

1. **The page navigates while a snapshot, `find` or `eval` runs** (context destroyed between two calls): the command answers a clean error (`the page navigated during the snapshot: run it again`) or retries once on the new document, never prints a mix of two documents nor hangs. Test in Task 6.
2. **A page with a strict CSP** (`script-src 'self'`, no `unsafe-eval`) and a page that defines a global `module`, patches `Array.prototype.map` or `JSON.stringify`: snapshot and references still work, since the script runs in the isolated world. Test in Task 5.
3. **Control and bidi characters in a page title or URL**, which reach the `Page:` line before any snapshot: cleaned like any page text. Test in Task 9.
4. **A request that never finishes** (`/never.png`, a long poll): `requests` lists it as pending (`GET pending ...`), `request <n>` answers its headers and says the body is not complete yet, without waiting. Test in Task 7.
5. **Two panes of one task snapshot the same frame at once**: no reference is handed out twice, and `counters.json` ends with the highest number (written whole, never torn). Test in Task 4.

---

## Phase A: checks and gate

### Task 1: Verify the CDP behaviors and the script's cost in the pinned Chromium

The spec's four "verified in task 1" points, and its "Cost" targets. The checks stay as tests: they guard the next Chromium pin the way step 1's certificate tests do.

**Files:**
- Create: `crates/sh1ft-browser/tests/cdp_checks.rs`, fixtures `crates/sh1ft-browser/tests/fixtures/frames.html` (a same-origin `iframe` and a cross-origin one, `localhost` inside `127.0.0.1`), `frames-child.html`, `rows.html` (5,000 table rows of invented bookings, built by a script)
- Modify: `crates/sh1ft-browser/tests/support/mod.rs` (`TlsServer` serving a fixture by path; a `Server::url_on(host, path)` for `localhost`)
- Create: `docs/spikes/05-step-2-cdp-checks.md` (question, setup, results, lessons, as spike 04)

**Interfaces:**
- Consumes: `Cdp::launch`, `Cdp::call`, `Cdp::events`, `Cdp::noise` (step 1), `support::chromium()`, `support::Server`.
- Produces: the results the later tasks rely on, written in the spike page: on which session cross-origin iframes attach with `Target.setAutoAttach` at browser level and at page level; on which session `Security.certificateError` of a cross-origin iframe is raised, and whether `setOverrideCertificateErrors` is accepted there; whether `Page.addScriptToEvaluateOnNewDocument {worldName: "sh1ft", runImmediately: false}` creates a world named `sh1ft` in every frame of its target (`executionContextCreated` with `auxData.type == "isolated"`); whether `Network.getResponseBody` fails after a new document commits; the cost numbers.

- [ ] **Step 1: Write the tests** (they use raw `Cdp`, no product code; each asserts the behavior the design assumes, so a failure is the finding):
  - `cross_origin_iframes_attach_as_their_own_target`: browser-level `Target.setAutoAttach {autoAttach:true, waitForDebuggerOnStart:true, flatten:true}`, then the same on the page session; load `frames.html`; an `attachedToTarget` with `targetInfo.type == "iframe"` arrives on the page's session (record whether one arrives at browser level too); `Runtime.runIfWaitingForDebugger` on it lets the child's `load` fire.
  - `a_certificate_error_in_a_cross_origin_iframe_reaches_us`: `frames.html` over HTTP on `127.0.0.1` holding an iframe `https://localhost:<tls port>/` (self-signed); the iframe session gets `Security.enable` then `setOverrideCertificateErrors {override:true}` (assert accepted), the event is answered `continue`, the iframe's document loads (`Runtime.evaluate` of `document.title` in its session gives the fixture's title) (superseded by the gate ruling of 2026-12-22, see Global Constraints).
  - `the_registered_world_exists_in_every_frame`: `Page.addScriptToEvaluateOnNewDocument {source: "globalThis.__sh1ft = 1", worldName: "sh1ft"}` on the page and on the iframe session at attach; after load, every frame id (`Page.getFrameTree` on each session) has an `executionContextCreated` with `auxData.type == "isolated"`, `name == "sh1ft"`, and `__sh1ft` is `1` there and `undefined` in its default context.
  - `a_body_is_gone_once_a_new_document_commits`: `Network.enable` with the spec's buffer sizes, load `index.html`, keep its `requestId`, `getResponseBody` works; navigate to `title.html`; `getResponseBody` of the old id fails (record the message, the answer's text uses it).
  - `the_injected_script_costs` (`#[ignore]`, run by hand): reads `SH1FT_INJECTED` (the script extracted by hand for this task, see Step 2), times the wrapper's `Runtime.evaluate` on `index.html` and on `rows.html`, then `ariaSnapshot(document.body, {mode:'ai'})` on `rows.html`; 7 runs each, interleaved, prints median and max.
- [ ] **Step 2: Extract the script by hand for the measure**, into the scratchpad: download `https://registry.npmjs.org/playwright-core/-/playwright-core-1.66.1.tgz`, check `shasum -a 512` against the spec's hex, take the literal as spike 04 did; its sha256 must equal the spec's `c4a5431a...`.
- [ ] **Step 3: Run** `cargo test -p sh1ft-browser --test cdp_checks`, then `SH1FT_INJECTED=<path> cargo test -p sh1ft-browser --test cdp_checks the_injected_script_costs -- --ignored --nocapture`. Expected: four PASS; script under 50 ms and snapshot under 500 ms medians (superseded by the gate ruling of 2026-12-22, see Global Constraints).
- [ ] **Step 4: Write spike 05** with each result, and fix the spec where a check moved a fact (the "verified in task 1" sentences become "verified (spike 05)").
- [ ] **Step 5: Gate.** Every check as assumed and the cost within target: go on. Otherwise stop and ask the owner, with the design change each difference implies.
- [ ] **Step 6: Commit** `test(runtime): check the step 2 CDP behaviors in the pinned chromium`

---

## Phase B: the engine (`crates/sh1ft-browser`)

### Task 2: Vendor the injected script

**Files:**
- Create: `xtask/src/playwright.rs`, `crates/sh1ft-browser/vendor/playwright/{injected.js,LICENSE,NOTICE,pin.toml}`, `repos/playwright/` (`packages/injected/`, `packages/isomorphic/`, `packages/playwright-core/src/server/` of tag `v1.66.1`, commit `4222ebe7f99e30789ee65f29b14ac9f29f7ff9bd`, through `git archive` of a shallow fetch)
- Modify: `xtask/src/main.rs` (subcommand `playwright [--check]`, usage line), `xtask/src/bundle.rs` (`layout`), `AGENTS.md` (vendored table row and update procedure for `repos/playwright`), `docs/integrations/browser.md` (moving the script's pin), `docs/architecture/decisions/0003-single-dmg-distribution.md` (layout block)

**Interfaces:**
- Produces:
  - `playwright::Pin { version: String, url: String, sha512: String, script_sha256: String }`, `playwright::pin(root: &Path) -> Result<Pin, String>`
  - `playwright::extract_literal(bundle: &str) -> Result<String, String>`: finds `// packages/playwright-core/src/generated/injectedScriptSource.ts`, takes the first single-quoted literal after it, decodes `\n \t \r \' \" \\ \xHH \uHHHH \u{...}`; any other escape, a missing marker or literal is `Err` naming the step.
  - `cargo xtask playwright` writes `injected.js`, `LICENSE`, `NOTICE` only once every check passed (write to a temp file in the same folder, then rename); `--check` rebuilds into `target/playwright-check/` and fails if `injected.js` differs.
  - Bundle: `Contents/Resources/playwright/LICENSE` and `NOTICE`.

- [ ] **Step 1: Write the failing tests** in `playwright.rs` and `bundle.rs`
  - `the_pin_is_read_from_the_toml`.
  - `escapes_decode`: `'a\nb\x41\u00e9\u{1F600}\'\\'` gives `a`, newline, `bA`, `é`, `😀`, `'`, `\`.
  - `an_unknown_escape_is_refused` (`'\q'`), `a_missing_marker_is_refused`, `a_missing_literal_is_refused`, each `Err` naming its step.
  - `a_wrong_checksum_is_refused` (as `chromium.rs`).
  - `playwright_notices_ship_in_the_bundle` beside `chromium_and_its_license_ship_in_the_bundle`.
- [ ] **Step 2: Run** `cargo test -p xtask` - Expected: FAIL.
- [ ] **Step 3: Implement**, then run `cargo xtask playwright`; `shasum -a 256 crates/sh1ft-browser/vendor/playwright/injected.js` equals `c4a5431a065449d30ad2c2cfa4e886cdeb9911671f945463c77a917f2588adbe`.
- [ ] **Step 4: Snapshot `repos/playwright`**: `git fetch --depth 1 --no-tags https://github.com/microsoft/playwright v1.66.1`, check `FETCH_HEAD` is `4222ebe7...`, `git archive FETCH_HEAD packages/injected packages/isomorphic packages/playwright-core/src/server | tar -x -C repos/playwright`; write the row and the procedure in `AGENTS.md` ("Playwright is a partial snapshot, not a subtree").
- [ ] **Step 5: Run** `cargo test -p xtask`, `cargo xtask playwright --check` - Expected: PASS, no diff.
- [ ] **Step 6: Commit** `build(deps): vendor playwright's injected script 1.66.1`

### Task 3: Sessions: iframes, workers, the record route, the watcher

**Files:**
- Modify: `crates/sh1ft-browser/src/cdp.rs` (`LIFECYCLE`, `Route::Record`, `Recorder`), `src/browser.rs` (`Pump::attached`, `install`, `open_page`), `src/lib.rs`
- Create: `crates/sh1ft-browser/src/frames.rs` (frame registry), `crates/sh1ft-browser/src/watcher.js` (the password watcher, about 30 lines), fixtures `worker.html`, `worker.js`
- Test: unit tests in `cdp.rs`, `frames.rs`; `tests/sessions.rs`

**Interfaces:**
- Consumes: Task 1's results (where iframes attach, where certificate errors arrive).
- Produces:
  - `pub trait Recorder: Send + Sync { fn record(&self, event: &Event); }`; `Cdp::launch(exe, profile, recorder: Arc<dyn Recorder>)`. The reader calls `record` itself for `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Log.entryAdded`, `Network.requestWillBeSent`, `requestWillBeSentExtraInfo`, `responseReceived`, `responseReceivedExtraInfo`, `loadingFinished`, `loadingFailed`; `Page.frameNavigated` is recorded **and** sent on the lifecycle channel. Anything else stays noise.
  - `LIFECYCLE` gains `Runtime.executionContextCreated`, `Runtime.executionContextDestroyed`, `Runtime.executionContextsCleared` (`Target.` already covers `detachedFromTarget`).
  - `Frames` (in the pump, shared by `Page` as `Arc<Mutex<Frames>>`): `FrameInfo { frame_id: String, session: String, seq: Option<u32>, isolated: Option<i64>, default: Option<i64> }`; `Frames::by_frame(&self, id: &str) -> Option<&FrameInfo>`, `Frames::main(&self) -> Option<&FrameInfo>`; fed by `executionContextCreated` (`auxData.frameId`, `auxData.isDefault`, `auxData.type == "isolated"` with `name == "sh1ft"`), `executionContextDestroyed`, `executionContextsCleared` (per session), `Target.detachedFromTarget` (drops that session's frames). Each change bumps a per-frame generation so a cached script instance (Task 5) knows it is gone.
  - `install(cdp, session, kind: SessionKind)`, `SessionKind { Page, Iframe }`: `Security.enable` + `setOverrideCertificateErrors` on `Page` only (`Iframe` skips them: an iframe session refuses the `Security` domain, and Chromium raises its certificate errors on the page's session, spike 05), `Page.enable`, `Page.setLifecycleEventsEnabled`, `Page.addScriptToEvaluateOnNewDocument {source: WATCHER, worldName: "sh1ft"}`, `Runtime.enable`, `Log.enable`, `Network.enable {maxTotalBufferSize: 52428800, maxResourceBufferSize: 10485760}`, `Target.setAutoAttach {autoAttach:true, waitForDebuggerOnStart:true, flatten:true}`, in that order, before `Page.enable` returns to a caller.
  - `Pump::attached`: page and iframe targets are installed; **every** attached session (workers, service workers included) then gets `Runtime.runIfWaitingForDebugger`, also when the install failed.
  - Superseded 2026-12-23: recovery removed, owner decision (the answer is a `fire` sent at once; no replay, no `recovered_certificate_drops`, no `a_dropped_certificate_error_is_recovered` nor `a_newer_navigation_is_not_replayed`).
  - The pump's certificate answer (spec "A dropped certificate error", spike 05): `Security.handleCertificateError` is sent with nothing awaited before it, as a `call` whose reply is awaited in a task of its own (replacing step 1's `fire` for this call, so the pump never waits); on `Unknown event id` for an accepted local host, that frame is navigated again once with `Page.navigate {url, frameId}` sent on the page's session (accepted there for an out-of-process iframe). The frame comes from one source, `Page.frameRequestedNavigation`, kept per frame id (its latest only) from the page's session and from each of its iframe sessions (a first load comes on the page's session, a later navigation inside an out-of-process iframe on the iframe's own session, spike 05); the error's `requestURL` must equal the kept `url` exactly. Replayed only when the kept request is still that frame's latest and its `reason` is neither `formSubmissionPost` nor `reload`; the entry is dropped on that frame's `Page.frameNavigated` or `Page.frameDetached` and on `Target.detachedFromTarget` of its session. A second drop is left as it is. The pump counts recovered drops (`Browser::recovered_certificate_drops()`, for tests and diagnostics).
  - `WATCHER`: `include_str!("watcher.js")`. In each document it keeps `globalThis.__sh1ftSensitive` (a `WeakSet`) of sensitive inputs (spec "Passwords are hidden": `type=password`, `autocomplete` naming `current-password`, `new-password` or `one-time-code`, or one of those at any moment since load), from `DOMContentLoaded`, `focusin`/`input`/`change` in capture via `composedPath()[0]`, and a `MutationObserver` (`childList`, `subtree`, attributes `type` and `autocomplete` with `attributeOldValue`). The scan and the observer also walk every open shadow root they meet (at `DOMContentLoaded` and in each added subtree, through `element.shadowRoot`), and observe it the same way; a shadow root attached to a host already in the page, never focused nor typed into, is the one case left out, written in `docs/risks.md` (Task 11).

- [ ] **Step 1: Write the failing tests**
  - `cdp.rs`: `record_events_reach_the_recorder_without_loss` (5,000 `Runtime.consoleAPICalled` with no noise reader: the recorder counts 5,000, a call still gets its reply); `a_main_frame_navigation_is_recorded_and_lifecycle`.
  - `frames.rs`: `contexts_fill_and_clear_the_registry` (created isolated `sh1ft` and default for one frame, destroyed, cleared per session, detached target drops its frames).
  - `tests/sessions.rs`: `a_dedicated_worker_runs` (parity 9: `worker.html` posts to a worker and sets `document.title` from its answer within 2 s); `a_cross_origin_iframe_is_installed` (its session has the `sh1ft` world and `Network` events with its session id reach the recorder); `the_watcher_remembers_a_shown_password` (type in a `type=password` input through `Page::input`, flip it to `text` by script, then `__sh1ftSensitive.has(input)` is `true` in the `sh1ft` world); `the_page_cannot_see_the_watcher` (`typeof __sh1ftSensitive` is `undefined` in the default world); `a_self_signed_local_iframe_loads_through_the_pump` (through `Browser::start`, not raw CDP: a page on `127.0.0.1` holding `https://localhost:<tls port>/` self-signed, the iframe's title is read; the same iframe on the machine's LAN address is refused); `a_dropped_certificate_error_is_recovered` (through `Browser::start`: a page holding the self-signed `https://localhost:<tls port>/` iframe plus a same-origin iframe appended at once, so a commit lands while the certificate error waits; loaded again and again, at most 100 loads, until `recovered_certificate_drops()` is at least 1, which the test requires; every load reads the iframe's title; then 20 runs of the test in a row green); `a_newer_navigation_is_not_replayed` (unit test of the kept-request table: a frame that requested `a` then `b`, a drop of `a` replays nothing; a `formSubmissionPost` is not replayed; `frameNavigated` and `frameDetached` drop the entry).
- [ ] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [ ] **Step 3: Implement.** Every caller of `Cdp::launch` passes a recorder: `src/browser.rs` (`Browser::start`) one that ignores everything until Task 4, and the tests `tests/pipe.rs`, `tests/launch.rs`, `tests/cdp_checks.rs` a no-op one from `tests/support/mod.rs`.
- [ ] **Step 4: Run** - Expected: PASS, step 1's tests included.
- [ ] **Step 5: Commit** `feat(runtime): attach iframes and workers and record page events`

### Task 4: The task record: logs, bug counts, counters

**Files:**
- Create: `crates/sh1ft-browser/src/record.rs`, `src/logs.rs` (console and request rings)
- Modify: `src/browser.rs` (`Browser::start` takes the record), `src/fleet.rs` (`counters_path`), `src/error.rs` (`UnknownRequest`), `src/lib.rs`; the callers of `Browser::start`: `src/browser.rs` tests, `tests/fleet.rs`, `tests/support/mod.rs`, and `crates/sh1ft/src/window/browsers.rs` (`browser_for`: a record opened on `counters_path` for each start until Task 9 keeps one per task; `api_error_of` maps `UnknownRequest` to `Internal` until Task 9 gives it its code), so the workspace builds after this task
- Test: unit tests in each; `tests/record.rs`

**Interfaces:**
- Consumes: `Recorder` (Task 3).
- Produces:
  - `fleet::counters_path(run: &Path, task: &str) -> Result<PathBuf, BrowserError>` (`<run>/browser/<key>/counters.json`).
  - `TaskRecord::open(counters: PathBuf) -> TaskRecord` (reads the file; missing or unreadable means zeros); `impl Recorder for TaskRecord`.
  - `Browser::start(exe, profile, viewport, record: Arc<TaskRecord>)`; the `Page` keeps the `Arc<TaskRecord>` (later tasks read it there, no method takes it as a parameter); it tells the record its page session (`TaskRecord::set_main_session`) so the main frame's `frameNavigated` (no `parentId`, on that session) is the navigation mark.
  - Counters: `TaskRecord::next_frame_seq(&self) -> u32` (1, 2, ...; 0 is the main frame); `TaskRecord::ref_floor(&self, seq: u32) -> u64`; `TaskRecord::raise(&self, seq: u32, highest: u64)`, which writes the file (0600, `write_no_follow` of a temp name then `rename`) only when a number rises, under a mutex of its own (`counters`), never the logs' mutex the CDP reader takes.
  - Logs: `ConsoleEntry { at: SystemTime, level: Level, text: String, source: Option<String>, from_network: bool }`, `Level { Error, Warning, Info, Debug }` (mapping verbatim from spec "Console", an uncaught exception is `Error`), ring of 1,000 with `dropped: u64`; `RequestEntry { n: u64, request_id: String, session: String, loader_id: String, method: String, url: String, resource: String, status: Option<u16>, failure: Option<String>, canceled: bool, size: Option<u64>, started: Instant, ended: Option<Instant>, request_headers: Vec<(String, String)>, response_headers: Vec<(String, String)>, mime: Option<String>, after_mark: bool }`, ring of 500, numbered per task, keyed by `requestId` (each redirect a new entry), `data:`, `blob:` and WebSockets left out; truncations as in Global Constraints. Navigation marks: `Mark { at_console: u64, loader_id: String, url: String }`, URL cut at 500, a ring of 500 of their own (the oldest dropped), independent of the console and request rings.
  - `BrowserError::UnknownRequest { asked: u64, kept: Option<(u64, u64)> }`, declared here (Task 6 adds the other new variants).
  - `TaskRecord::request_entry(&self, n: u64) -> Result<RequestEntry, BrowserError>` (`UnknownRequest` with the kept range otherwise); `TaskRecord::bug_requests(&self) -> Vec<RequestEntry>` (failed requests since the last mark, newest last, for the pane's chips).
  - Bugs: `NewCounts { console_errors: u32, console_warnings: u32, exceptions: u32, failed_requests: u32, dialogs: u32 }` (serde, `snake_case`), `NewCounts::is_zero` (the bug line's text is built from its wire twin, Task 9); `TaskRecord::take_new(&self) -> NewCounts` (since the previous `take_new` of the task); `TaskRecord::record_dialogs(n)`; `TaskRecord::page_bugs(&self) -> u32` (errors + failed requests since the last mark, for the sidebar); a `Log.entryAdded` with `source == "network"` is kept, not counted; a failed request is a `loadingFailed` with `canceled == false`, or a status >= 400.
  - `TaskRecord::end_logs(&self)`: empties logs and marks (the browser's end: close, pane close, task close, quit); the counters stay.

- [ ] **Step 1: Write the failing tests**
  - `logs.rs`: `levels_map_as_the_spec_says` (table of console types and `Log` levels); `the_console_ring_drops_and_counts` (1,005 entries: 1,000 kept, `dropped == 5`); `long_text_and_stacks_are_cut`; `a_redirect_is_a_request_of_its_own`; `marks_are_a_ring_of_500` (one console entry, then 1,000 main-frame navigations: 500 marks kept); `extra_info_headers_win` (`Set-Cookie` only in the `ExtraInfo` event is kept); `data_and_websocket_requests_are_left_out`; `since_the_mark_keeps_the_document_request` (document request before the mark with the new `loaderId`, plus later ones; an older one left out).
  - `record.rs`: `counts_are_since_the_last_take`; `network_log_entries_are_not_counted`; `a_canceled_request_is_not_a_bug`; `counters_survive_a_new_record` (raise, then `TaskRecord::open` on the same path gives the floor); `a_counter_file_is_private` (mode 0600, a symlink at its path is refused).
  - `tests/record.rs`: Review Focus 5, `concurrent_raises_never_tear_the_file` (16 threads raising seq 0 to 1..=1,000 at random: the file parses and holds 1,000); `a_console_message_at_load_is_kept` (fixture logs at parse time, before any command: present after `goto`).
- [ ] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [ ] **Step 3: Implement.** The logs' mutex is held for one append and never across I/O; the counters' write holds only the counters' mutex.
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): keep the task's console and requests and count new bugs`

### Task 5: The script in the page

**Files:**
- Create: `crates/sh1ft-browser/src/inject.rs`, `crates/sh1ft-browser/src/wrapper.js` (sh1ft's code appended after the source), fixtures `csp.html` (served with `Content-Security-Policy: script-src 'self'`), `hostile.html` (defines `module`, patches `Array.prototype.map` and `JSON.stringify`)
- Modify: `tests/support/mod.rs` (a header per fixture, for `csp.html`), `src/page.rs`
- Test: `tests/inject.rs`

**Interfaces:**
- Consumes: `Frames` (Task 3), `TaskRecord::next_frame_seq`, `ref_floor` (Task 4).
- Produces:
  - `const SOURCE: &str = include_str!("../vendor/playwright/injected.js")`.
  - `Injected { session: String, context: i64, object: String /* objectId */, seq: u32, generation: u64 }`; `inject::instance(page: &Page, frame_id: &str) -> Result<Injected, BrowserError>`: the cached one while its frame's generation holds, else one `Runtime.evaluate {expression: wrapper, contextId: <isolated sh1ft context>, returnByValue: false}`. The `sh1ft` world is the one the watcher's registration made (Task 3), never `Page.createIsolatedWorld`; `seq` is 0 for the main frame, else `TaskRecord::next_frame_seq()` on the frame's first use, kept by frame id for the browser's life; a frame whose world is not there yet is waited for up to the command's timeout.
  - The wrapper, built in Rust as `"(() => { const module = {};\n" + SOURCE + "\n;\n" + WRAPPER_JS + "\n})()"` with the options JSON substituted in `WRAPPER_JS` (never in `SOURCE`): `{isUnderTest: false, sdkLanguage: "javascript", testIdAttributeName: "data-testid", stableRafCount: 1, browserName: "chromium", shouldPrependErrorPrefix: true, isUtilityWorld: true, frameSeq: <seq>, customEngines: []}`. It returns `{ injected, refs: Map<string, Element>, render: renderAriaSnapshotAsYaml, floor }`, sets the instance's `lastRef` to `ref_floor(seq)`, fills `refs` from `_lastAriaSnapshotForQuery` after every snapshot of that frame (full or partial) and drops the entries of disconnected elements, and installs the password getters (spec "Passwords are hidden": `HTMLInputElement.prototype.value`, `Attr.prototype.value` for `value`, `Element.prototype.getAttribute('value')`) returning `<hidden, N characters>` when the input is **currently** sensitive (its `type` is `password`, or its `autocomplete` names `current-password`, `new-password` or `one-time-code`, both read with the isolated world's own native getters saved before redefining) **or** is in `__sh1ftSensitive`.
  - The only functions that name script methods, each a `Runtime.callFunctionOn` on `Injected.object`: `aria_snapshot_json(&Injected, root: RootSpec, depth: Option<u32>) -> Value`, `render_yaml(&Injected, tree: &Value) -> String`, `resolve(&Injected, selector: &str, strict: bool) -> Resolved` (`Resolved { One(String /* objectId */), None, Many(String /* strict_mode message */) }`), `as_locator(&Injected, selector: &str) -> String`, `parse_and_check(&Injected, selector: &str) -> Result<(), String>`, `element_states(&Injected, element: &str, states: &[&str], frame_visible: bool) -> Result<(), String>`, `ref_of(&Injected, reference: &str) -> Option<String>` (the table, connected and still carrying it), `highest_ref(&Injected) -> u64`. `RootSpec { Body, Element(String /* objectId */) }`; `Body` is `body,frameset,:root:not(html)`.

- [ ] **Step 1: Write the failing tests** in `tests/inject.rs`
  - `every_script_call_works_on_the_pinned_script`: on `index.html`, each function above is called once and answers (this is the test that fails when the pin moves and a hook or method is gone: `renderAriaSnapshotAsYaml`, `lastRef`, `_lastAriaSnapshotForQuery`, `ariaSnapshot`, `querySelector`, `parseSelector`, `elementState`/`checkElementStates`, `utils.asLocator`).
  - `the_page_cannot_reach_the_instance` (in the default world, no global the wrapper sets; patching `HTMLInputElement.prototype` in the page does not change what the snapshot reads).
  - Review Focus 2: `a_strict_csp_page_is_still_read` (`csp.html`: snapshot of its button); `a_hostile_page_is_still_read` (`hostile.html`: same).
  - `a_new_document_gets_a_new_instance` (navigate: generation moves, the next call injects again).
  - `references_start_above_the_floor` (record floor 40 for seq 0: the first reference is `e41`).
- [ ] **Step 2: Run** `cargo test -p sh1ft-browser --test inject` - Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): run playwright's injected script in each frame`

### Task 6: Snapshots, references and `find`

**Files:**
- Create: `crates/sh1ft-browser/src/snapshot.rs`, `src/find.rs`, `src/files.rs`, fixture `app.html` (parity 1: headings, links, labelled inputs, a filled password in a field, in a `cell`, in a `button`'s content, a controlled input whose `value` attribute holds a password, a "show" button, a hidden button, `aria-hidden` content, an open shadow root, a same-origin and a cross-origin iframe)
- Modify: `src/page.rs`, `src/error.rs`, `src/lib.rs`, `crates/sh1ft/src/window/browsers.rs` (`api_error_of` maps the new variants to `Internal` until Task 9 gives them their codes: its `match` is exhaustive)
- Test: unit tests in `find.rs`, `files.rs`; `tests/snapshot.rs`

**Interfaces:**
- Consumes: `inject::*` (Task 5), `Frames` (Task 3), `TaskRecord::raise` (Task 4).
- Produces:
  - `BrowserError` gains `StaleRef { reference: String }`, `NoMatch { target: String, hint: Option<String> }`, `StrictMode(String)`, `Eval(String)`, `NoBrowser`, and `Navigated` (Review Focus 1: "the page navigated during the command: run it again"), each with its one-line `Display`.
  - `Page::snapshot(&self, target: Option<&str>, depth: Option<u32>, timeout: Duration) -> Result<String, BrowserError>`: the YAML. Frames merged as the spec says: the frame's `aria_snapshot_json`, then each `iframe` node's frame via `DOM.describeNode` (`frameId`), with the remaining depth, grafted, rendered by the first frame's instance; a failed frame stays a leaf; a partial snapshot merges the iframes inside its target the same way. After each frame, `raise(seq, highest_ref)`.
  - `files::write_numbered(dir: &Path, name: &dyn Fn(u64) -> String, bytes: &[u8]) -> io::Result<PathBuf>` (first free number, `create_new`, never follows a symlink); `files::Cut { text: String, total: usize, cut: bool }`, `files::cut_lines(text: &str, limit: usize) -> Cut` (whole lines only).
  - `find::matches(yaml: &str, text: &str, max: usize) -> Found`, `Found { text: String, shown: usize, more: usize }`: lines whose name, text or `/url` contains `text` (case ignored, accents as written, whitespace normalized), each with its ancestor lines, at most `max`.
  - The step 2 commands' engine side lives on `Page`; the app writes the files (Task 9).

- [ ] **Step 1: Write the failing tests**
  - `files.rs`: `cut_keeps_whole_lines`; `numbered_files_never_replace` (two writers: two numbers).
  - `find.rs`: `a_match_keeps_its_ancestors`; `case_and_spaces_are_ignored_accents_are_not` (`brumelonde` finds `Brumelonde`, `hotel` does not find `Hôtel`); `matches_past_the_limit_are_counted`.
  - `tests/snapshot.rs` (each with its `// Playwright 1.66.1:` comment, checked by hand in the scratchpad):
    - parity 1, `the_app_snapshot_matches_playwright`: the YAML equals the committed expected file `tests/fixtures/app.snapshot.yml` with reference numbers replaced by `eN`, except the password, which shows `<hidden, N characters>` on its own line, in the `cell`'s name, and still after "show" made it `type=text` (typed and shown through `Page::input` before the first snapshot); `a_strict_mode_message_hides_the_password` (the controlled input's selector matching two elements: the message holds the mask).
    - parity 2: `a_reference_survives_a_second_and_a_partial_snapshot`; `a_renamed_element_gets_a_new_reference`; `a_removed_element_is_stale`; `a_reference_is_stale_after_a_navigation` (same fixture reloaded: the old `e5` is `StaleRef`, never another element); `a_reference_is_stale_after_a_restart` (new `Browser` on the same record).
    - `a_never_touched_password_in_a_shadow_root_is_hidden` (an open shadow root added 300 ms after load holds a `type=password` input whose value a script sets, never focused: the snapshot shows `<hidden, N characters>`); `a_shown_password_in_a_later_shadow_root_stays_hidden` (the same input, typed by script then flipped to `type=text` before the first snapshot: still hidden, through the watcher's shadow-root walk).
    - parity 8: `a_huge_page_is_whole_in_the_file` (`rows.html`: YAML over 40,000 characters, `cut_lines(…, 40_000).cut`, file whole).
    - `a_document_without_body_is_waited_for` (`about:blank` then a page that adds `body` after 500 ms: snapshot within timeout).
    - Review Focus 1: `a_navigation_during_a_snapshot_is_said` (a fixture that navigates itself 50 ms after load, snapshot sent at once: `Ok` of one document or `Err(Navigated)`, never a mix, within the timeout).
- [ ] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): snapshot the page with playwright's aria format`

### Task 7: Targets, `eval`, element screenshots, request detail

**Files:**
- Create: `crates/sh1ft-browser/src/locator.rs` (port of the accepted subset of `repos/playwright/packages/isomorphic/locatorParser.ts`), `src/target.rs`, `src/eval.rs`, `src/detail.rs`, fixtures `targets.html`, `slide.html` (a button that slides in), `requests.html` (a 500, a refused port, a redirect, a POST, a `Set-Cookie`, a request from the cross-origin iframe)
- Modify: `src/page.rs`, `src/browser.rs`, `tests/support/mod.rs` (`/status/<n>`, `/cookie`, `/echo` for POST)
- Test: unit tests in `locator.rs`; `tests/targets.rs`, `tests/eval.rs`, `tests/element_screenshot.rs`, `tests/requests.rs`, `tests/console.rs` (fixture `console.html`)

**Interfaces:**
- Consumes: `inject::*` (Task 5), `Page::snapshot` (Task 6), logs (Task 4).
- Produces:
  - `locator::to_selector(input: &str) -> Result<String, String>`: `getByRole`, `getByText`, `getByLabel`, `getByPlaceholder`, `getByAltText`, `getByTitle`, `getByTestId`, `exact`, for `getByRole` `name`, `checked`, `disabled`, `expanded`, `includeHidden`, `level`, `pressed`, `selected`; string or `/regex/flags`; `.first()`, `.last()`, `.nth(n)`, `.locator('<css>')`. `None` of these shapes: `Err` listing the accepted forms. A string that does not start with `getBy` is not a locator (CSS, passed as is).
  - `Target { Ref(String), Selector(String) }`, `target::parse(input: &str) -> Result<Target, BrowserError>` (`e5`, `f2e4` are refs).
  - `Page::snapshot`'s `target` (Task 6 takes a reference or a raw selector) now goes through `Page::resolve`, so the three target forms, `no_match` and `strict_mode` hold for a partial snapshot; `screenshot <target>` and `eval <js> <target>` use the same path.
  - `Page::resolve(&self, target: &str, timeout: Duration) -> Result<Element, BrowserError>`, `Element { frame_id: String, session: String, object: String, label: String /* "e5" or "element" */ }`: a reference in its frame's table, else `StaleRef` with nothing else; a selector in the main frame, retried until the timeout on no match, then `NoMatch` with the hint "an element inside an iframe is reached through its reference from snapshot"; several at once `StrictMode`.
  - `Page::eval(&self, js: &str, target: Option<&str>, timeout: Duration) -> Result<String, BrowserError>`: main world (default context of the main frame, or of the element's frame through `DOM.describeNode` + `DOM.resolveNode`), the spec's wrapper text verbatim, the value turned to text in the page (JSON, `[Circular]`, `<button#save.primary>`, `[Function name]`, `undefined`, BigInt digits); a throw is `Eval("<message> (line N)")`; at the timeout `Runtime.terminateExecution` on that session, then `Timeout("eval")`. Refused with `OwnerHasControl` while the owner has control.
  - `Page::element_screenshot(&self, target: &str, timeout: Duration) -> Result<(Vec<u8>, String), BrowserError>`: `element_states(['visible','stable'], frame_visible)`, `DOM.scrollIntoViewIfNeeded`, `DOM.getContentQuads`, clip in document coordinates (quads + each cross-origin owner's content box offset + `Page.getLayoutMetrics` `pageX`/`pageY`), `captureBeyondViewport: true` when larger than the viewport; retried until the timeout, then `Timeout("<ref>: not visible|not stable")`.
  - `detail::request_detail(record: &TaskRecord, browser: Option<&Browser>, n: u64) -> Result<RequestDetail, BrowserError>`: the entry from `TaskRecord::request_entry`, then post data and body from the browser when one lives (the session the entry last saw); without a live browser (idle stop, crash) the headers are still answered and the body is `Gone("the browser stopped since")`. `RequestDetail { entry: RequestEntry, post_data: Option<String>, body: Body }`, `Body { Text(String), Binary(Vec<u8>, &'static str /* ext */), Gone(String) /* Chromium's reason */, Pending }`; `ext` from the MIME list of the spec, never the URL; secrets of headers masked by `detail::mask_headers`.

- [ ] **Step 1: Write the failing tests**
  - `locator.rs`: `a_table_of_locators_gives_playwrights_selectors` (at least: `getByRole('button', { name: 'Save' })` -> `internal:role=button[name="Save"i]`, `exact: true` -> `s`, double quotes and option order varied, `getByText(/réserv/i)`, `getByTestId('book')` -> `internal:testid=[data-testid="book"s]`, `.nth(2)` -> `>> nth=2`, `.locator('.x')` -> `>> .x`); `unknown_forms_list_the_accepted_ones` (`frameLocator(...)`, `filter(...)`).
  - `tests/targets.rs` (parity 3): `each_locator_form_finds_what_playwright_finds`; `as_locator_gives_the_canonical_input_back` (each canonical form through `inject::as_locator`); `two_matches_give_the_strict_mode_message`; `an_element_only_in_an_iframe_is_no_match_with_the_hint`; `a_partial_snapshot_by_locator` (`getByRole('navigation')`: the YAML of that element only; a locator with no match is `NoMatch`, one with two is `StrictMode`).
  - `tests/eval.rs` (parity 6): an expression, a function, a promise, a cycle (`[Circular]`), `window`, a thrown error (`Eval` with its line), `an_endless_loop_stops_at_the_timeout` (1 s: `Timeout`, then a second `eval` answers), `a_reference_in_the_cross_origin_iframe` (`el => el.textContent`), `eval_is_refused_while_the_owner_has_control`.
  - `tests/element_screenshot.rs` (parity 7): the PNG's size is the element's box at scale 2 for `a_button_that_slides_in`, `a_button_below_the_fold`, `a_button_in_the_cross_origin_iframe`, `an_element_taller_than_the_viewport`.
  - `tests/requests.rs` (parity 5 and Review Focus 4): `a_500_is_a_failed_request`; `a_refused_connection_is_failed_with_its_reason`; `a_redirect_is_two_requests`; `a_post_body_is_read`; `set_cookie_is_hidden`; `a_request_from_the_cross_origin_iframe_is_kept`; `a_body_after_a_navigation_is_said_gone`; `a_pending_request_answers_without_waiting` (`/never.png`: `Body::Pending` within 1 s); `a_request_is_read_after_the_browser_stopped` (close the `Browser` without `end_logs`: `request_detail(record, None, n)` gives the headers and `Body::Gone`); parity 4, `tests/console.rs`: a log, a warning, an error at load, an unhandled rejection, an error in the cross-origin iframe, a CSP violation (`Log.entryAdded`), 5,000 messages in a loop (ring drops and says so; `document.title` set after the loop is read within 2 s).
- [ ] **Step 2: Run** `cargo test -p sh1ft-browser` - Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): resolve targets, evaluate and capture elements`

### Task 8: What `console`, `requests` and `request` print

**Files:**
- Create: `crates/sh1ft-browser/src/report.rs`
- Test: unit tests in `report.rs`

**Interfaces:**
- Consumes: logs (Task 4), `RequestDetail` (Task 7), `files::cut_lines` (Task 6).
- Produces:
  - `ConsoleQuery { level: Level, all: bool, clear: bool }`, `report::console(record: &TaskRecord, query: &ConsoleQuery) -> String`: `[error] 14:03:12.408 Uncaught TypeError: rooms is undefined (http://localhost:3000/app.js:12:5)`, oldest first, since the mark (or `--all`, each mark a line `-- navigated to <url>`), `312 older entries were dropped`, newest entries that fit in 40,000 then `N older entries: run with --filter or a level`; `clear` empties after printing.
  - `RequestsQuery { filter: Option<String>, static_too: bool, all: bool, clear: bool }`, `report::requests(record, &RequestsQuery) -> String`: `12 POST 500 http://localhost:3000/api/bookings (fetch, 312 B, 45 ms)`, `13 GET failed net::ERR_CONNECTION_REFUSED http://localhost:4000/health (fetch)`, `14 GET pending http://... (image)`; static resources (`Image`, `Font`, `Script`, `Stylesheet`, `Media`) only with `static_too` unless failed; URL cut at 500.
  - `report::request(detail: &RequestDetail) -> (String, Option<(Vec<u8>, &'static str)>)`: the text, and a body to write as `response-<n>.<ext>` when binary or over 20,000 characters (the app writes it and appends `Body: <path>`).

- [ ] **Step 1: Write the failing tests**: `console_lines_read_as_the_spec_shows`; `levels_filter_at_or_above`; `all_shows_navigations`; `dropped_entries_are_said`; `requests_hide_successful_static_ones`; `a_failed_static_one_is_listed`; `filter_is_a_substring`; `a_big_body_goes_to_a_file`; `header_values_are_cut_at_2000`; `an_unknown_number_says_the_kept_range` (`UnknownRequest { asked: 3, kept: Some((340, 839)) }` displays `kept: 340 to 839`).
- [ ] **Step 2: Run** - Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): print the task's console and requests`

---

## Phase C: the app

### Task 9: Wire, handler and `sh1ft browser` for step 2

**Files:**
- Create: `crates/sh1ft-api/src/text.rs`
- Modify: `crates/sh1ft-api/src/wire.rs`, `crates/sh1ft-api/src/lib.rs`, `crates/sh1ft/src/api/handlers.rs` (`check_browser_call`: a `Snapshot.filename` must be absolute like `Screenshot`'s), `crates/sh1ft/src/window/browsers.rs` (records, routing, the control and use table), `crates/sh1ft-cli/src/args.rs`, `main.rs`, `output.rs`, `crates/sh1ft-cli/src/context.md`
- Create: `crates/sh1ft/src/window/browser_commands.rs` (`run_command` and the file helpers move here from `browsers.rs`, which is past 1,400 lines)
- Test: their test modules; `crates/sh1ft-cli/tests/command.rs`; `crates/sh1ft/tests/api.rs`

**Interfaces:**
- Consumes: everything of Phase B.
- Produces (wire):
  - `BrowserCommand` gains `Snapshot { target: Option<String>, depth: Option<u32>, filename: Option<PathBuf> }`, `Find { text: String }`, `Console { level: Option<String>, all: bool, clear: bool }`, `Requests { filter: Option<String>, static_too: bool, all: bool, clear: bool }`, `Request { n: u64 }`, `Eval { js: String, target: Option<String> }`; `Screenshot` gains `target: Option<String>` (`#[serde(default)]`).
  - `BrowserResult` gains `text: Option<String>` (the printed block, already cut) and `new: BugCounts` (`#[serde(default)]`), `BugCounts` (`Default`) the wire twin of `NewCounts` with the same fields (`sh1ft-browser` does not depend on `sh1ft-api`); `browser_commands.rs` converts with one `From<NewCounts>`, and the bug line's text is built once, by `BugCounts::line(&self) -> Option<String>` (`New since last command: 1 console error, 1 failed request (run sh1ft browser console, requests)`, plurals, `None` when zero): the CLI prints it from `new` after a success, the app puts it at the end of `detail` on a failure.
  - `text::clean(s: &str) -> Cow<'_, str>`, `text::escape_json(s: &str) -> String` (the same characters as `\uXXXX`, surrogate pairs for non-BMP Cf).
  - `ApiError` gains `detail: Option<String>` (`#[serde(default)]`); `ErrorCode` gains `StaleRef`, `NoMatch`, `StrictMode`, `EvalError`, `UnknownRequest`, `NoBrowser`.
  - `WorkspaceWindow.records: HashMap<String, Arc<TaskRecord>>`, made on a task's first browser start from `counters_path`, handed to every `Browser::start` of that task, removed with the task (folder deleted as step 1 does); `end_logs` on close, pane close, task close, quit, not on crash or idle stop.
- Rules:
  - The spec's table: `snapshot`, `find`, `screenshot <target>` start the browser and count as use; `eval` too, refused under control; `console`, `requests`, `request` never start one, answer `no_browser` when the task has no record or its logs ended, and do not count as use.
  - Every answer, success or failure, carries `take_new()`: as `new` in `BrowserResult`, and on a failure the line goes in `detail`. Dialogs dismissed count (`record_dialogs`).
  - `stale_ref`: `detail` is the current full snapshot, cut and written as any snapshot. `snapshot` writes `snapshot-r<n>.yml` (`-part` with a target) under the files folder or `--filename`; `find` writes the full snapshot only when matches are cut (`12 more matches in <path>`); `eval` over 20,000 characters writes `eval-<n>.json`; `request` writes `response-<n>.<ext>`.
  - The `Page:` line's URL and title go through `text::clean` (Review Focus 3).
  - History: every step 2 command is a gesture with its intent; the thumbnail after `snapshot`, `find`, `eval`, `screenshot`, never after the three log readers.
  - CLI: `snapshot [target] [--depth N] [--filename F]`, `find <text>`, `console [level] [--all] [--clear]`, `requests [--filter T] [--static] [--all] [--clear]`, `request <n>`, `eval <js> [target]`, `screenshot [target] [--full-page] [--filename]` (`--full-page` with a target is a usage error); output: `Page:` line, `text`, `File:`, restart line, then the bug line; on failure the reason then `detail` on stderr; `--json` through `text::escape_json`. `sh1ft browser help` lists the step 2 commands and the three target forms.
  - `context.md`: the browser paragraph becomes the spec's text (398 characters) verbatim.

- [ ] **Step 1: Write the failing tests**
  - `text.rs`: `controls_and_format_characters_are_escaped` (`"a\u{202E}b\u{7}c\u{200B}\n\t"` -> `a\u{202e}b\u{7}c\u{200b}` with newline and tab kept); `json_escape_covers_the_same_set`.
  - `handlers.rs`: `a_relative_snapshot_filename_is_refused`.
  - `wire.rs`: `the_bug_line_reads_as_the_spec_shows` (plurals, `None` when zero); one round trip per new command against fixed JSON; `screenshot` without `target` still parses (old JSON); the six codes in `snake_case`; `ApiError` without `detail` parses.
  - `args.rs`: `snapshot_takes_a_target_and_depth`; `console_level_and_flags`; `requests_flags`; `request_needs_a_number`; `eval_takes_js_then_a_target`; `screenshot_full_page_with_a_target_is_refused`.
  - `output.rs`: `the_bug_line_follows_the_answer`; `a_failure_prints_reason_then_detail`; `json_escapes_format_characters`; Review Focus 3, `a_title_with_a_bidi_override_is_cleaned`.
  - `browser_commands.rs`: `log_readers_never_start_a_browser` (`no_browser`); `eval_is_refused_under_control_snapshot_is_not`; `log_readers_do_not_count_as_use`.
  - `tests/api.rs`: `a_pane_snapshots_its_page` (fixture title in the YAML, a `snapshot-r1.yml` under `<run>/browser/<key>/files/`); `a_500_shows_in_the_next_answers_bug_line`; `a_stale_ref_carries_the_snapshot`; `references_survive_a_close_and_open` (`e` numbers after `close` then `open` are above the previous ones, read from `counters.json`); `two_tasks_never_see_each_others_logs`; `page_text_is_cleaned_everywhere` (a fixture whose title, a button name, a console message and an `eval` value hold `\u{202E}` and `\u{7}`: the `Page:` line, the snapshot text and its `snapshot-r<n>.yml`, `console` and `eval` all show `\u{202e}`, and none holds a raw U+202E or U+0007 (BEL may arrive already escaped by JSON or YAML as `\u0007` or `\x07`)).
  - `command.rs`: `browser_help_lists_step_2` (no socket: lists `snapshot`, `find`, `console`, `requests`, `request`, `eval`); `context_prints_the_text_in_a_pane` still passes under 2000.
- [ ] **Step 2: Run** `cargo test -p sh1ft-api -p sh1ft-cli -p sh1ft` - Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(runtime): read the task's page with sh1ft browser`

### Task 10: Bug counts in the pane and the sidebar

**Files:**
- Modify: `crates/sh1ft/src/window/browsers.rs` (`Gesture.bugs`), `crates/sh1ft/src/browser/overlay.rs`, `crates/sh1ft/src/browser/paint.rs`, `crates/sh1ft/src/browser/view.rs` (the panel), `crates/sh1ft/src/sidebar/tasks.rs` (`BrowserMark.bugs`)
- Test: unit tests in `overlay.rs`, `sidebar/tasks.rs`

**Interfaces:**
- Consumes: `NewCounts`, `TaskRecord::page_bugs`, `TaskRecord::bug_requests`, `detail::request_detail` (Tasks 4, 7), `report::console`, `report::request` (Task 8).
- Produces:
  - `Gesture.bugs: u32` (the sum of the counts its answer carried); `Chip` shows a red count when non-zero.
  - `Overlay.bug_chips: Vec<BugChip>`, at most three then `+N`: `BugChip { Console { errors: u32 }, Request { n: u64, status: Option<u16>, path: String } }`, read as `● 1 erreur`, `● 500 /api/session`.
  - A click on a chip opens a text panel over the frame (the unfolded history's panel) holding `report::console` at `error`, or that request's `report::request` text; Escape or a click outside closes it.
  - `BrowserMark.bugs: u32` from `page_bugs`; `● 2` after the thumbnail, nothing when zero.

- [ ] **Step 1: Write the failing tests**: `a_gesture_after_bugs_carries_its_count`; `bug_chips_stop_at_three_then_fold`; `a_request_chip_reads_status_and_path`; `the_sidebar_shows_page_bugs_after_the_thumbnail`; `no_bugs_no_dot`.
- [ ] **Step 2: Run** `cargo test -p sh1ft` - Expected: FAIL.
- [ ] **Step 3: Implement** the model, then the drawing (over the frame, never into the page) and the panel.
- [ ] **Step 4: Run** - Expected: PASS.
- [ ] **Step 5: Commit** `feat(ui): show the task browser's bugs in the pane and sidebar`

### Task 11: Docs, risks, and the reference day of step 2

**Files:**
- Modify: `docs/integrations/browser.md` (the script, worlds, frames, logs, references, the counters file), `docs/integrations/agents.md` (the new commands), `docs/risks.md` (the password rule and what it misses: a secret field without the markers, and a shadow root attached to a host already in the page, never focused nor typed into; secrets left unmasked: request bodies, query strings, other API-key headers, console text; invisible characters closed), `docs/superpowers/specs/2026-12-18-embedded-browser-design.md` (step 2 status and every fact the work moved), `AGENTS.md` (docs list)

- [ ] **Step 1:** Write the docs.
- [ ] **Step 2: Cost again, in the build:** `cargo test -p sh1ft-browser --test cdp_checks the_injected_script_costs -- --ignored --nocapture` with `SH1FT_INJECTED` pointing at the committed `injected.js`; numbers into `browser.md`. Target: script under 50 ms, snapshot of 5,000 rows under 1 s. Above target: stop and ask the owner.
- [ ] **Step 3:** `cargo xtask dmg`, relaunch sh1ft from the bundle (allowed without asking, `relaunch-sh1ft-freely`), frontmost-PID check before any keystroke, screenshots by window id (`no-blind-gui-keystrokes`).
- [ ] **Step 4:** From a pane: serve the fixtures with `sh1ft run --name web -- python3 -m http.server 8765 --directory crates/sh1ft-browser/tests/fixtures`, then `sh1ft browser open http://127.0.0.1:8765/app.html --intent "Lis la page Brumelonde"`, `snapshot`, `find réserver`, `eval "document.title"`, `screenshot e5`, `goto http://127.0.0.1:8765/requests.html`, `requests`, `request <n>` of the 500, `console error`. Expected: each answer as the spec shows, a bug line after the `goto`, the pane's chips and the sidebar's `● N`, a click on a chip opens the panel.
- [ ] **Step 5:** Type a password in `app.html` as the owner, press "show", then `snapshot`: the field reads `<hidden, N characters>`. `cat counters.json` under the run folder: the highest numbers. `git status` clean.
- [ ] **Step 6: Commit** `docs(runtime): document what agents read in the task browser`
- [ ] **Step 7:** Report what was clicked and what was scripted, with screenshots; then the step's merge request through `/pr`.
