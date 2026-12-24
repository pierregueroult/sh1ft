# The task browser

A headless ungoogled-chromium that agents drive with `sh1ft browser <command>` and the owner
watches in a pane. Why: [0007](../architecture/decisions/0007-sh1ft-drives-its-own-chromium.md).
Design: [embedded browser](../superpowers/specs/2026-12-18-embedded-browser-design.md).
Measurements: [spike 03](../spikes/03-chromium-pipe.md),
[spike 04](../spikes/04-playwright-injected-script.md) (the injected script) and
[spike 05](../spikes/05-step-2-cdp-checks.md) (CDP behaviors, cost). Crate: `crates/sh1ft-browser`; the pane
and the fleet of browsers: `crates/sh1ft/src/browser/` and `window/browsers.rs`.

## Engine and pipe

- sh1ft speaks the Chrome DevTools Protocol itself, on `smol`, in the client process.
- **A pipe, never a port.** Chromium reads commands on fd 3 and writes on fd 4. Each message is
  one JSON text ended by a NUL byte. When sh1ft ends, the pipe closes and Chromium exits.
- The pipe's ends are close-on-exec, set by `fcntl` after `pipe`: macOS has no `pipe2`. In
  between, a process the app spawns on another thread (git, glab) can inherit them and hold
  Chromium's pipe open, so a Chromium that died reads as gone only once that child exits too. A
  few system calls wide, accepted on macOS; the Linux port takes `pipe2(O_CLOEXEC)`
  (`launch.rs`, `pipe`).
- Whether a browser has exited is asked of its pid only while sh1ft still holds the child: once
  taken (by the close that waits for it), the answer is whether it was reaped, never the pid,
  which the system may have given to another process (`Browser::exited`).
- Launch flags (`launch.rs`): `--headless`, `--remote-debugging-pipe`, `--use-mock-keychain`,
  `--no-first-run`, `--no-default-browser-check`, `--force-device-scale-factor=2`,
  `--user-data-dir=<profile>`, then `about:blank`. Never passed: `--remote-debugging-port`,
  `--no-sandbox`, `--ignore-certificate-errors`.
- Chromium inherits only `HOME`, `PATH`, `TMPDIR` and `LANG`: the app's `SH1FT_*` and `HC_*`
  variables never reach it. It runs in its own process group, so its helpers end with it.
- The executable is `Contents/Helpers/Chromium.app` in the bundle. Debug builds take
  `SH1FT_CHROMIUM` instead; release builds never do.
- Signing is ad hoc, with the hardened runtime and `disable-library-validation` on every
  component ([toolchain](../build/toolchain.md)). The risk it carries is in
  [risks](../risks.md).

## The pinned release and how to move it

The pin is `xtask/chromium.toml`: tag, url, our sha256, the upstream checksum and the signer's
team id. `cargo xtask chromium` downloads and verifies it
([toolchain](../build/toolchain.md)). Moving it is its own change:

1. Take the release from the project's GitHub release page and check the asset against the
   published checksum (it catches corruption, not a compromised release).
2. Run `codesign -dv --verbose=4` and `spctl -a -vv` on the upstream app before stripping
   anything: that is what authenticates it.
3. Write the new tag, url, both sums and `team_id` in `xtask/chromium.toml`.
4. Refresh `crates/sh1ft/resources/chromium/LICENSE` for the new tags.
5. Run the browser tests until green, the certificate tests included: they are what fails if a
   Chromium drops `Security.setOverrideCertificateErrors`.

A pin more than one Chromium stable release behind is a condition to switch to our own build
(decision 0007).

## The injected script and how to move it

sh1ft reads pages with Playwright's own compiled injected script (spike 04), committed in
`crates/sh1ft-browser/vendor/playwright/`: `injected.js`, the package's `LICENSE` (Apache-2.0)
and `NOTICE`, and `pin.toml` (version, tarball url, the tarball's sha512, the script's sha256).
`cargo xtask bundle` copies `LICENSE` and `NOTICE` to `Contents/Resources/playwright/`.

`cargo xtask playwright` downloads the `playwright-core` tarball into a fresh folder under
`target/playwright/` (https only), refuses it unless `shasum -a 512` gives the pin, untars only
`package/lib/coreBundle.js`, `LICENSE` and `NOTICE`, finds the module comment
`// packages/playwright-core/src/generated/injectedScriptSource.ts`, takes the first
single-quoted literal after it and decodes its escapes (any escape it does not know is an
error), then refuses the script unless its sha256 is the pin. Only then are the three files
written, each staged beside its target and renamed into place; a failing step names itself and
leaves the committed files as they were. `cargo xtask playwright --check` rebuilds them into
`target/playwright-check/` and fails if one differs from the committed copy.

Moving it is its own change:

1. Take the version from npm and check the tarball's `dist.integrity` (sha512, base64) against
   the registry; write the version, url and the sha512 in hex in `pin.toml`.
2. Extract the script once by hand (spike 04's method), check it reads as the expected
   module, and write its sha256 in `pin.toml` as `script_sha256`.
3. Run `cargo xtask playwright`, then `cargo xtask playwright --check`.
4. Move `repos/playwright` to the tag of the same version (`AGENTS.md`, "Playwright is a
   partial snapshot, not a subtree").
5. Run the browser tests until green, the parity suite included: the script is internal API,
   and every call sh1ft makes into it lives in
   `crates/sh1ft-browser/src/inject.rs` and its `wrapper.js`, whose test
   (`tests/inject.rs`, `every_script_call_works_on_the_pinned_script`) calls each of them on
   the committed script.

## Profiles and files

Under the window's run folder, one folder per task, named by the task's key (16 lowercase hex
characters, nothing else is accepted as a path):

```
<run>/browser/<key>/profile        Chromium's user data
<run>/browser/<key>/files          screenshots, snapshots, eval values and response bodies, outside the repository
<run>/browser/<key>/counters.json  the task's frame and reference counters
```

Both folders are mode 0700; a folder that is a symlink, a file or another user's is refused, and
one open to others is narrowed. At the next start, folders of tasks that no longer exist are
deleted.

`counters.json` (`fleet::counters_path`) holds the last frame sequence given and the highest
reference number given in any frame: `{"frame_seq": 2, "highest": 40}`. It outlives the task's
browsers and sh1ft itself, so a restarted browser never hands out a number an agent may still
hold. While a record lives, each frame sequence has its own floor; a new record starts every
frame above `highest`. Two numbers keep the file a few bytes however many frames a task meets,
so it always rereads whole (a file over 4 KB is not ours). It is written whole, mode 0600, to a
temp name of its own (`fleet::write_private_no_follow`) then renamed over the file, under the
counters' own mutex, each time one of its two numbers rises; a symlink at its path is left as it
is and never read through. A file missing, unreadable or not JSON reads as zeros. A browser's end keeps it; the task's close deletes
it with the whole folder. A write that fails never stops the command: the record keeps its error
(`take_unsaved`) and the window says it to the owner in a banner after the next answer.

## Lifecycle

- **One browser per task**, shared by its panes, started by the first command.
- **At most 4 browsers.** Starting a fifth stops the one idle the longest.
- **Idle stop**: a browser off screen with no command and no owner input for 15 minutes is
  stopped, checked every minute. Its profile stays. Off screen: its pane is not shown, or no
  window of the app can be seen (hidden, minimized, covered, on another Space: macOS's
  `NSApplicationDidChangeOcclusionStateNotification`, `window::watch_app_seen`). A window that
  is only in the background still shows its panes. The app's occlusion is the whole app's: the
  settings window in sight keeps the browsers on screen.
- **Never frozen**: a page off screen is not put in `Page.setWebLifecycleState` `frozen`. Frozen,
  it runs no timer, so an agent command that waits on one hangs; set `active` again it stays
  `hidden` and runs no animation frame (Chromium 159, `tests/lifecycle_probe.rs`). An evaluation,
  a screenshot, a snapshot and a `goto` still answered on a frozen page (probe, 2026-12-23). The
  CPU it saves was within the noise of a loaded machine, on a page that already streams nothing.
- **Restart**: after a crash or a stop, the next command starts Chromium again on the kept
  profile. The answer says so once (`Browser restarted (cookies kept, tabs lost)`).
- **Closing the task ends its browser and deletes its whole folder** (profile, files, counters),
  once its start in progress and its end are over (`fleet::remove_task`, never through a
  symlink). A task closes with its last terminal, even with its browser pane open. A quit keeps
  the folders; the next app start deletes those of tasks that no longer exist. So does the folder
  a first start had already prepared, when the task closed meanwhile and the start then failed:
  nothing deletes it before that next start. Closing the
  browser pane (`cmd-w`) asks first, then ends the browser, its files kept.
- **Logs end with a normal end**: a close (`sh1ft browser close`, the pane, the task) and a quit
  end the task's logs, and `console`, `requests` and `request` then answer `no_browser`. A crash
  or an idle stop keeps them for the restart.
- **Quitting sh1ft ends every browser** (a quit waits up to 12 s).
- **Cookies reach the disk about every 30 s** (measured once, 2026-12-21). A browser that
  crashes sooner can lose the newest ones. A stop or a close writes them out first.

## Certificates

A certificate error is accepted only when the page's host is exactly `localhost`, `127.0.0.1`
or `::1`, on any port. `a.localhost` and `localhost.example` are refused. The rule is installed
per page session with `Security.setOverrideCertificateErrors`, answered through
`Security.handleCertificateError`; it is a deprecated CDP domain. A refused certificate ends a
`goto` with a reason that names the host rule.

- **Page sessions only.** An iframe session refuses the `Security` domain (`Command can only be
  executed on top-level targets`), and Chromium raises the certificate errors of every frame of
  a page, out-of-process iframes included, on the page's session (spike 05).
- **A dropped error is not replayed.** The answer is sent at once, nothing awaited before it,
  its reply ignored. Still, while an error waits, any commit elsewhere in the page (another
  frame's document, even a `pushState`) makes Chromium forget it: the request ends
  `net::ERR_ABORTED`, a later answer gets `Unknown event id`, and no new error comes (spike 05,
  pinned by `a_commit_in_the_page_drops_a_waiting_certificate_error`). sh1ft does not navigate
  the frame again: such a load is browser-initiated (`Sec-Fetch-Site: none`, `SameSite=Strict`
  cookies sent) on behalf of whichever page caused the navigation, a confused deputy that no
  check of the page's URL closes (a remote opener drives a local popup, a remote iframe in a
  local page navigates itself to a local URL). The frame stays on its error; a reload usually
  fixes it (the same drop can happen again).
  Owner decision, 2026-12-23.

## Sessions and events

- **Attach.** Every page and iframe session calls `Target.setAutoAttach {autoAttach, flatten,
  waitForDebuggerOnStart: true}`, so its iframes and workers wait for sh1ft. When a target
  attaches, the pump installs it if it is a page or an iframe, then sends
  `Runtime.runIfWaitingForDebugger` to **every** attached session, workers and service workers
  included, also when the install failed: a session left waiting hangs its target. Workers get
  no domain. Cross-origin iframes (`localhost` inside `127.0.0.1` is another site) attach on
  their page's session; same-origin ones stay in the page's target.
- **Install** (`browser.rs`, in order, before the page is handed out): `Security.enable` and
  `Security.setOverrideCertificateErrors` (pages only), `Page.enable`,
  `Page.setLifecycleEventsEnabled`, the password watcher
  (`Page.addScriptToEvaluateOnNewDocument {source, worldName: "sh1ft"}`), `Runtime.enable`,
  `Log.enable`, `Network.enable` (50 MB of response bodies per page, 10 MB per response),
  `Target.setAutoAttach`.
- **The `sh1ft` world.** The watcher's registration creates an isolated world named `sh1ft` in
  every new document of an installed session (not in a target's first `about:blank`). The page
  shares its DOM, not its JavaScript: `__sh1ftSensitive` is `undefined` to the page. The
  watcher (`watcher.js`) keeps there a `WeakSet` of every input that was sensitive at any moment
  since the document loaded (`type=password`, or an `autocomplete` naming `current-password`,
  `new-password` or `one-time-code`): the scan at `DOMContentLoaded`, `focusin`, `input` and
  `change` in capture (`composedPath()[0]`), and a `MutationObserver` on the document and on
  every open shadow root it meets, which also records an input whose old `type` was
  `password`. A shadow root attached to a host already in the page, and never focused nor typed
  into, is not seen.
- **Frames** (`frames.rs`): the pump keeps, per frame id, the session its document runs in, its
  default context and its `sh1ft` world, from `Runtime.executionContextCreated`,
  `executionContextDestroyed`, `executionContextsCleared` (per session) and
  `Target.detachedFromTarget`. Each change gives the frame a new generation, never reused.
  `Page::frame` and `Page::main_frame` read a copy of it, never holding the pump's lock; the
  main frame's id is its target's (`Page::main_frame_id`).
- **Routes in the CDP reader**, which never waits:
  - **lifecycle**, unbounded, read by the pump: page load and lifecycle, navigations
    (`frameNavigated`, `navigatedWithinDocument`),
    dialogs, contexts, certificate errors, `Target.*`, `Inspector.*`;
  - **record**: `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Log.entryAdded` and
    `Network.requestWillBeSent`, `requestWillBeSentExtraInfo`, `responseReceived`,
    `responseReceivedExtraInfo`, `loadingFinished`, `loadingFailed` go to the `Recorder` given to
    `Cdp::launch`, called by the reader itself, in order and without loss; it must return at
    once. `Page.frameNavigated` is recorded too (the navigation mark) and then sent on the
    lifecycle route. `Browser::start` takes the task's `TaskRecord` as the recorder and the page
    keeps it (`Page::record`);
  - **frame**: the newest screencast frame, a slot of one;
  - **noise**: everything else, at most 1,024 waiting, then dropped and counted.

## The script in each frame

`inject.rs` runs Playwright's injected script (`inject::SOURCE`) in the `sh1ft` world of a frame
and holds every call sh1ft makes into it. Nothing is injected at page load: `inject::instance`
makes the instance on the first command that needs the frame.

- **Instance.** One `Runtime.evaluate` in the frame's `sh1ft` world (the watcher's, never
  `Page.createIsolatedWorld`), named by its `uniqueContextId` (the `uniqueId` of its
  `Runtime.executionContextCreated`, kept in the frame registry), never by its numeric id, which
  after a cross-process navigation can name another context, the page's own included;
  `returnByValue: false`, of the wrapper
  `(() => { const module = {};\n<source>\n;\n<wrapper.js>\n})()`. `wrapper.js` gets the
  options (Playwright's for Chromium: `stableRafCount: 1`, `isUtilityWorld: true`,
  `frameSeq`, `customEngines: []`...) and the floor by substitution; the source is never
  edited. It returns the instance, sh1ft's reference table and the hooks
  (`renderAriaSnapshotAsYaml`, `lastRef`). The page keeps the instance per frame while the
  frame's generation holds; a new document, or a context destroyed or cleared, makes the next
  call inject again. A frame whose world is not there yet is waited for until the command's
  timeout; a document replaced during the evaluation, even one that answered, is retried on its
  successor. Every later call goes to the instance's object, so it stays in that world.
- **Frame numbers.** 0 for the main frame; any other takes `TaskRecord::next_frame_seq` on its
  first use and keeps it, by frame id, for the browser's life. Its references read `f<n>e<m>`.
- **References.** `lastRef` starts at `TaskRecord::ref_floor(seq)`, so a new document, a new
  browser or a relaunched sh1ft never hands out a number the task gave before. Every snapshot
  of the frame, full or partial, puts its references in the table and drops the entries whose
  element left the document; `ref_of` answers an element still connected and still carrying
  that reference (a new role or name gives a new one). Elements carry their reference in the
  world, so every instance of one world shares a count (`__sh1ftWorld.highest`): each snapshot
  starts above it and raises it, and two instances made at once never give the same number.
- **Passwords.** Once per world, the wrapper redefines `HTMLInputElement.prototype.value`,
  `Attr.prototype.value` (for a `value` attribute) and `Element.prototype.getAttribute('value')`
  to answer `<hidden, N characters>` (code points) for a sensitive input: one in the watcher's
  set, or sensitive now (its `type` is `password` or its `autocomplete` names
  `current-password`, `new-password` or `one-time-code`, read with the native getters). An empty
  value stays empty. The page and its own scripts read the real values.
- **Named access.** An element's `id`, or the `name` of a form, image or embed, names a window
  property in every world, the `sh1ft` world included (checked in Chromium 159: `<a
  id="__sh1ftMasked">` made `typeof __sh1ftMasked` `"object"` there). sh1ft's own globals
  (`__sh1ftWorld`, `__sh1ftSensitive`) are therefore read only as own data properties of the
  world's global, which only `defineProperty` makes; a global is never trusted by its value.
- **The page cannot reach it**: the world shares the DOM, not the globals or prototypes, so a
  page that defines `module`, patches builtins or sets a strict `Content-Security-Policy` is
  read as any other (`tests/inject.rs`).
- **Calls**, each a `Runtime.callFunctionOn` on the wrapper's object, without a timeout of
  their own (the command's applies): `aria_snapshot_json` (`ai` mode, from
  `body,frameset,:root:not(html)` or an element, with an optional depth; `None` while the
  document has no root; its `json` as text), `merge_frames`, `render_yaml`, `resolve` (one
  element, none, or several: their count and Playwright's strict mode message), `as_locator`, `parse_and_check`, `element_states` (`checkElementStates`),
  `ref_of`, `highest_ref`. An exception in the script is a `Protocol` error naming it. Each is
  sent in the queue's agent slot, held only while it is sent (`Page::queued`), so the owner's
  input keeps its place; the owner's control is not checked, reading is always allowed. A
  snapshot settles the world's count (`sync`) in a `finally`, so numbers given before a throw
  are never given again.
- **Remote objects.** Every object a call leaves in a world (an element, a list of matches, a
  thrown exception, which Chromium gives an object even to a call by value) belongs to an
  `objectGroup`. A command makes one `Scope` (`scope.rs`, group `sh1ft-<n>`), passes it to every
  call that hands objects back, and its drop sends `Runtime.releaseObjectGroup` to each session
  it used, on success, error or cancel alike. The release is fired without waiting and outside
  the queue, since a drop cannot wait; the next call on the session orders it. A call by value
  without a scope puts its exception in `sh1ft-thrown`, released at once.
  `many_commands_leave_no_remote_object_behind` (`tests/targets.rs`) counts the page's live DOM
  nodes after a garbage collection (`HeapProfiler.collectGarbage`, `Memory.getDOMCounters`)
  around 60 rounds of resolve, eval and partial snapshot on an element then removed: without
  the release each round keeps two nodes alive (120 more), with it none.

## Cost

`cargo test -p sh1ft-browser --test cdp_checks the_injected_script_costs -- --ignored
--nocapture`, with `SH1FT_INJECTED` naming the committed `injected.js`: seven runs of each
measure, interleaved, a fresh document each time. Measured on 2026-12-23 (Apple M3 Pro, load
average about 5), test build, the middle of three runs' medians, then one `--release` run:

| Measure | Test build | Release | Target |
| --- | --- | --- | --- |
| Script, `index.html` | 11.4 ms | 3.7 ms | under 50 ms |
| Script, `rows.html` (5,000 rows) | 11.9 ms | 3.8 ms | under 50 ms |
| Full snapshot of `rows.html`, inside the page | 562 ms | 559 ms | |
| Full snapshot of `rows.html`, round trip | 635 ms | 604 ms | under 1 s |

The snapshot is 1,842,482 characters. This measures the script's own `ariaSnapshot` on one
frame, not `Page::snapshot`'s whole path (JSON tree, frames merged, rendered, escaped, written),
and not from the bundle.

## Snapshots

`Page::snapshot(target, depth, timeout)` (`snapshot.rs`) answers Playwright's `ai` YAML,
checked line for line against what `page.ariaSnapshot({ mode: 'ai' })` of Playwright 1.66.1
prints for `tests/fixtures/app.html` (`app.snapshot.yml`, `tests/snapshot.rs`), passwords
aside. Everything sits under the command's deadline, the instances' waits included.

- **Frames merged** as `ariaSnapshotWithBaseURIForFrame` does in Playwright's server: the
  frame's `aria_snapshot_json`, then for each `iframe` node it rendered (`iframeRefs` that are in
  `iframeDepths`), the element (`ref_of`), its `DOM.describeNode` `frameId` (in-process or in
  its own target), that frame's instance and snapshot, grafted under the node by
  `inject::merge_frames` in the parent's world: the node takes the frame's `baseURI` (printed
  `- /baseURI:`) and, unless the frame is empty, its nodes in place of its text. A frame that
  cannot be read (detached, crashed, its world not there yet: never waited for) leaves the
  iframe a leaf. The merged tree is rendered by the first frame's instance. After each frame's
  snapshot, `TaskRecord::raise(seq, highest_ref)`.
- **Trees travel as text.** A tree sent by value fails past Chromium's 300 levels (`CBOR: stack
  limit exceeded`) and serde_json reads 128, so each frame's
  `json` leaves its world as `JSON.stringify` text, is merged and rendered in a world with
  `JSON.parse`, and is never parsed by sh1ft (`a_very_deep_page_is_read`: 200 nested lists and
  150 more in a frame). Playwright 1.66.1 times out on that page. A reply serde_json still
  cannot read ends its call with a `Protocol` error, its `id` read without the rest
  (`cdp::reply_id`), instead of leaving the call to its timeout.
- **Depth.** A frame's nodes sit one level below their iframe: an iframe at the limit stays a
  leaf, one just above it shows its frame's roots without their children. Playwright passes
  `depth - at - 1`, which its script reads as "no limit" at 0 and below, so it prints the whole
  frame there; sh1ft keeps to the limit.
- **Target.** None: the main frame from `body,frameset,:root:not(html)`, looked for again every
  100 ms while the document has none. Any other target is resolved as in "Targets" below.
- **A navigation during the command.** A call that meets a document that is gone is
  `Navigated` when the frame's generation moved. When Chromium answers that the context, the
  world (`uniqueContextId not found`, Chromium 159's words for a destroyed world) or the object
  is not found but the generation of the frame the command reads (a reference's own frame, else
  the main frame) has not moved, it is given 500 ms to move (Chromium
  can say a context is gone before its events arrive); if it does not, Chromium's error is the
  answer at once (`an_object_gone_without_a_navigation_is_said_at_once`). After a navigation, a
  whole snapshot runs once more, on the new document, under the same deadline; a partial one
  answers `Navigated` (`the page navigated during the command: run it again`). Never a mix of
  two documents (`a_navigation_during_a_snapshot_is_said`).

`find::matches(yaml, text, 50)` keeps the lines whose name, text or `/url` holds the text (case
ignored, accents as written, whitespace normalized), each after its ancestors' lines, and counts
the matches past the limit. `files::cut_lines` keeps the first whole lines within 40,000
characters; `files::write_numbered` writes `snapshot-r<n>.yml` and the other numbered files with
`create_new`, mode 0600, `O_NOFOLLOW`, at the first free number. The app prints and writes them
(step 2's wiring).

## Targets

`target.rs` turns what an agent names into one element, for a partial snapshot, `eval` and an
element screenshot (`Page::resolve` answers it alone).

- **Forms** (`target::parse`). Empty is refused. `e<n>` or `f<n>e<m>` is a reference. A string
  that starts with `getBy` or with a name and `(` is a locator, read by `locator::to_selector`;
  anything else is a CSS selector, as written. `to_selector` ports Playwright's
  `locatorParser.ts` for the forms an agent needs: `getByRole(role, { checked, disabled,
  selected, expanded, includeHidden, level, name, pressed, exact })`, `getByText`, `getByLabel`,
  `getByPlaceholder`, `getByAltText`, `getByTitle` (each with a string, `{ exact }` or a
  `/regex/flags`), `getByTestId`, then `.first()`, `.last()`, `.nth(n)` and `.locator(css)`
  chained. Strings take either quote and JavaScript's escapes; a regex keeps its source, a `/`
  inside a class does not end it, its flags are checked and sorted. Each of the 33 forms of
  `a_table_of_locators_gives_playwrights_selectors` gives the selector
  `unsafeLocatorOrSelectorAsSelector` of Playwright 1.66.1 gives; `inject::as_locator` gives
  each one back as written (a double-quoted string comes back single-quoted). Any other call
  (`frameLocator`, `filter`, `and`, `getByRole` with `description`...) is refused with the list
  of accepted forms; a selector the script refuses is `Refused("<target> is not a selector:
  <reason>")`.
- **A reference**: its frame (by number, while the page knows it) and its table (`ref_of`);
  anything else is `StaleRef`.
- **A selector** reads the main frame only, as Playwright's `page.locator` does: none is looked
  for again every 100 ms until the deadline, then `NoMatch` with the hint "an element inside an
  iframe is reached through its reference from snapshot", given 50 ms before the deadline when
  a later look is still running, so a slow page gets `NoMatch` and not the command's timeout
  (`a_slow_search_still_says_no_match`); several are `StrictMode { target,
  count, detail }`, whose reason is one line (`getByRole('button') matches 2 elements`) and whose
  `detail` is Playwright's message listing them word for word, values masked. A navigation
  during the search starts it again on the new document.

## Eval

`Page::eval(js, target, timeout)` (`eval.rs`) runs the agent's code in the page's main world,
or in the main world of the target's frame (a cross-origin frame's own, through its reference),
never in sh1ft's world. It acts on the page: refused while the owner has control.

- **The call.** `js` goes between two fixed parts, `async function (element) {\n  const v = (\n`
  and `\n  );\n  return typeof v === 'function' ? await v(element) : await v;\n}` followed by
  `//# sourceURL=sh1ft-eval` and a newline (callFunctionOn wraps the declaration in parentheses,
  so a comment on the last line would swallow them otherwise). An expression, a promise, or a
  function of the element (`el => el.textContent`; `undefined` without a target) all work. It
  is a `Runtime.callFunctionOn` on the main world's `uniqueContextId`, or on the element
  resolved into that world (`DOM.describeNode`, `DOM.resolveNode` with the frame's default
  context), `awaitPromise`, the value left in the page. A second call turns it to text.
- **The text.** JSON with two spaces, except what JSON cannot say: `undefined`, `NaN`,
  `Infinity`, a BigInt's digits, `[Circular]`, `[Window]`, `<tag#id.class>` for an element
  (the node name for another node), `[Function name]`, `[Error: message]`, `[Array]` and
  `[Object]` past 64 levels. `toJSON` is used; a getter that throws is left out. Cut at
  5,000,000 characters with a line saying so. Playwright 1.66.1's `page.evaluate` fails on a
  cycle (`Converting circular structure to JSON`) and on a BigInt, and gives `ref: <Window>`
  and `ref: <Node>`.
- **A throw** is `Eval("<first line of its description> (line N)")`, `N` the line of the
  agent's code (from the first stack frame of `sh1ft-eval`, or the syntax error's own line);
  a thrown value that is not an error is said as it is.
- **The timeout.** At the deadline, a probe (`Runtime.evaluate` of `0`) gets 250 ms: a page
  still busy (an endless loop) gets `Runtime.terminateExecution`, which stops the script and
  leaves the page usable, and the answer is `Timeout("eval")`. Playwright 1.66.1 leaves such a
  page busy until it closes. A promise that never settles is left to the page.

## Element screenshots

`Page::element_screenshot(target, timeout)` (`element_shot.rs`) is Playwright's
`screenshotElement` (`screenshotter.ts`, `dom.ts`): the element's box, at the page's scale, as
PNG. Reading only: allowed while the owner has control. It still scrolls the element into view
(`DOM.scrollIntoViewIfNeeded`), so `screenshot <target>` can move the page under the owner's
eyes while the owner has control (allowed: the page's content is left as it was).

- **Each try**: the element (`target::element`), whether each owner iframe up the chain is
  visible (`DOM.getFrameOwner` in the parent's session, its `visible` state), a scroll into
  view, `checkElementStates(['visible', 'stable'])` (at most 1 s a try), a second scroll, then
  `DOM.getContentQuads`. A state missing, or a node without layout, is tried again after
  Playwright's pauses (0, 20, 100, 100 then 500 ms) until the deadline, then
  `Timeout("<label>: not visible|not stable|not connected")`, the label being the reference, or
  `element` for a locator or a selector (also what names the file). sh1ft scrolls before the states,
  Playwright after: a cross-origin frame out of view gets no animation frame, so its `stable`
  never answers (Playwright 1.66.1 waits there until its 30 s timeout).
- **The clip**: the quads' bounds, plus the offset of the owner iframe's content box
  (`DOM.getBoxModel`, read after the scroll) for each crossing into an out-of-process frame,
  plus, once, the page's visual viewport `pageX`/`pageY`, which turns viewport coordinates into
  the document's. A same-process frame's quads need no offset. The rectangle is enclosed in whole CSS pixels (Playwright's `enclosingIntRect`,
  1e-3 of tolerance), captured at scale 1 of the clip, so 2 image pixels per CSS pixel, with
  `captureBeyondViewport` when it does not fit the viewport (an element taller than it comes
  whole, the viewport is left alone). Playwright 1.66.1 adds the owner's border box instead of
  its content box: in `slide.html` (border 6 px, padding 4 px) its shot of the frame's button is
  10 px off right and down. `a_button_in_the_cross_origin_iframe` checks sh1ft's by its pixels.

## Request detail

`detail::request_detail(record, browser, n, timeout)` (`detail.rs`) answers request `n` of the
task's record: the entry, its post data and its body, read from the session that last reported
it, all within the command's timeout (`--timeout`, 10 s by default): a read past it is `Gone`.

- **Body**: `Text` when its MIME type is textual and its bytes UTF-8, else `Binary(bytes, ext)`,
  `ext` from the MIME type only (never the URL). `Gone(reason)` for a redirect hop ("a redirect
  has no body of its own"), a failure without a response (`no response: net::ERR_...`), a body
  Chromium no longer holds (its own words, `No resource with given identifier found` after a
  navigation, as Playwright 1.66.1 says) and a stopped browser ("the browser stopped since":
  the record still answers the headers). `Pending` while the response has not ended, at once.
- **Headers**: `Authorization`, `Proxy-Authorization`, `Cookie` and `Set-Cookie`, any case, are
  `<hidden, N characters>`; every other value is cut at 2,000 characters.

## Console and request reports

`report.rs` writes what `console`, `requests` and `request <n>` print (formats in the design,
"Console" and "Requests"). The text is the page's, raw: whoever prints it escapes it.

- `console` and `requests` answers hold 40,000 characters at most: the newest entries that fit,
  then `N older entries: run with a level (error, warning)` for `console`, `N older entries: run
  with --filter` for `requests`. An empty log prints nothing.
- `--clear` empties the whole log as it was read, the entries the level or the filter hid
  included; one that arrives during the command stays, and so does a request still in flight.
  Navigation marks and request numbers stay.
- A page's text never starts a line of a report: its continuation lines are indented (bodies
  whole), and `\r`, U+2028, U+2029 and the other line breaks count as newlines.
- The dropped entries line counts only those the answer would have shown: after the last
  navigation, unless `--all`.
- A static resource that is still pending is hidden like a successful one.
- `request` prints a request body over 20,000 characters cut, with a note, and writes no file
  for it: only a response body goes to one.

## The task record

One `TaskRecord` per task (`record.rs`), handed to each `Browser::start` of the task. The window
keeps it (`WorkspaceWindow::records`, its only owner): the task's first browser start opens it,
every later start gets the same one, and the task's close drops it. So a crash or an idle stop
keeps the logs, the bug counts and the request numbers; a normal end empties the logs.

- **Logs** (`logs.rs`), appended by the CDP reader under the logs' mutex, held for one append,
  never across I/O:
  - **console**: `Runtime.consoleAPICalled`, `Runtime.exceptionThrown` and `Log.entryAdded` of
    every page and iframe session, the last 1,000 (older ones dropped and counted). Levels:
    `error` and `assert` are errors, `warning` a warning, `debug` debug, any other console type
    info; `Log` levels by name, `verbose` debug; an uncaught exception is an error
    (`Uncaught TypeError: ...`). Arguments as Chromium describes them. Text cut at 2,000
    characters; an error keeps its first 5 stack frames under it, one a line
    (`    at name (url:line:column)`, the name cut at 200 characters); the source is `url:line:column`, 1-based, URLs cut at
    500 characters.
  - **requests**: from `Network.requestWillBeSent`, `requestWillBeSentExtraInfo`,
    `responseReceived`, `responseReceivedExtraInfo`, `loadingFinished`, `loadingFailed`, the last
    500, numbered per task from 1 (numbers go on past a browser's end), keyed by `requestId`,
    each redirect an entry of its own (the previous one gets the redirect's status and headers).
    `data:`, `blob:` and WebSockets are left out. Each entry remembers the last session that
    reported it. The `ExtraInfo` headers (with `Cookie` and `Set-Cookie`) win over the others; an
    `ExtraInfo` event that comes before its request waits for it (500 at most); a redirect hop
    keeps the headers of its own `responseReceivedExtraInfo` (`Set-Cookie` of a login's 302).
    URL cut at 4,096 characters, the headers of one request each way at 16 KB (the rest
    dropped), the method at 64 characters, the MIME type at 200.
  - **navigation marks**: the main frame's `Page.frameNavigated` on the page's session (no
    `parentId`) is a mark, kept in a ring of 500 of its own. "Since the last navigation" is the
    console entries after the mark, and the requests of the mark's `loaderId` (its document
    request, which comes before the mark) or started after it.
- **Bug counts**, since the task's previous `take_new`: console errors, warnings, uncaught
  exceptions, failed requests (a `loadingFailed` that is not a cancel, or a status of 400 or
  more, counted once) and dialogs (`record_dialogs`). A `Log.entryAdded` whose source is
  `network` is listed, not counted: its request already is. `page_bugs` counts the errors and
  failed requests since the last navigation, `bug_requests` lists those requests.
- **Counters**: `next_frame_seq` (1, 2, ...; 0 is the main frame), `ref_floor`, `raise`, kept in
  `counters.json` (see "Profiles and files").
- **`end_logs`** empties the logs and marks at the browser's end; the counters stay.

## Viewport and screencast

- The viewport is 1280x800 CSS pixels at scale 2 until `sh1ft browser resize`. The page never
  follows the pane's size: the pane scales the frames to fit.
- Screencast: JPEG, quality 75, every repaint, sized to the pane in device pixels. The pane
  keeps one frame slot: a frame replaced before it was read is acknowledged at once.
- A frame is acknowledged only after it was painted. Chromium 159 keeps 3 frames in flight
  without an ack, then waits (measured once, 2026-12-21).
- A frame drawn while those 3 wait for their ack is dropped by default, and a static page never
  draws again: after an agent `goto` the pane kept the old page until the next screenshot made
  Chromium draw. The screencast starts with `sendLastFrame: true`, so Chromium keeps the last
  frame drawn and sends it with the next ack (Chromium 159, measured 2026-12-23: 3 frames held
  across a `goto` then acknowledged gave no frame of the new page without it, one with it).
- A capture that renders the page at another size streams that render as a frame: the sidebar
  thumbnail's clip comes as a 240x150 frame (metadata 120x75), an element or full-page shot
  as its own size. On a static page Chromium then draws nothing more about every other time
  (measured 2026-12-23), and the pane kept the thumbnail, stretched to a blank smudge. After a
  thumbnail, an element shot or a full-page screenshot, `Page::renew_screencast` stops and
  starts a running screencast at its size, the same consumer reading on: a start always sends
  its first frame. Until the restart, the relay drops the frames of a capture at another size
  (an element or full-page shot; `Relay::hold`), so the pane keeps its last frame: before, a
  full-page shot's frame (the 1280x3000 page drawn 341x800) showed for 120 to 200 ms. The
  thumbnail's frame is not held: it is at the pane's size. The restart takes 2 s at most (`RENEW_TIMEOUT`, after the capture's own deadline); a stop
  or start that fails or does not answer ends the pane's frames, and the pane starts a stream
  of its own (`browser/view.rs`, `stream_ended`) rather than freeze on the capture's frame.
- Chromium draws a capture's clip and scale (the thumbnail's, an element's) through a device
  metrics override of its own, then puts the page's back. A main-frame navigation that commits
  during the capture makes it drop the capture unanswered and never put the page's override
  back: every later render (the pane, a plain screenshot) drew the page at the thumbnail's
  scale in the top-left corner, while `innerWidth`, the device pixel ratio and
  `visualViewport.scale` stayed right, until the browser restarted (Chromium 159, reproduced
  2026-12-23 with a `goto` sent 1 to 40 ms into a thumbnail; present since step 1's
  thumbnails). The thumbnail now ends at once with an error when the main frame navigates
  (`main_frame_navigated`) and takes 2 s at most (`THUMBNAIL_TIMEOUT`). After each capture,
  `Page::restore_viewport` sends the page's override again, under the lock a resize takes. The
  same override sent again fires no `resize` event in the page (measured).
- A plain screenshot taken while a thumbnail was drawn came out at the thumbnail's scale in a
  corner (reproduced 2026-12-23 with both sent within a few milliseconds). Every capture of a
  page (thumbnail, element, full page, viewport) and every resize now runs in one capture turn
  (`Page::capture_turn`), through the restore and the screencast's restart that follow it. The
  turn is taken first, then the agent slot (held only to send, never while Chromium draws),
  then the viewport's or the screencast's lock. The page's metrics an element shot or a
  thumbnail measures are read in the turn too. A capture cut short before its restore (its
  command's deadline) leaves it to the next capture, or to the element shot's own command: the
  restore's flag is cleared only once the restore and the restart have run. A `resize` waits
  for the turn within its own 10 s, so one sent behind a slow element or full-page capture can
  now time out (an agent command: it says so, and the agent sends it again).
- Each restart is a new screencast with no frame in flight. A pane that no longer shows (an app
  that cannot be seen included) stops its screencast, so no restart runs for it.
- The pane reads the page's title and address again on a frame, at most every 500 ms. A frame
  inside those 500 ms plans one read when they are up (`browser/view.rs`, `info_wait`), so the
  last frame of a navigation always gets the new title, and a read asked while one runs follows
  it instead of being dropped.
- The `sessionId` of a screencast frame is the same constant for every frame of a screencast,
  so an ack counts frames, it does not name one.
- A hidden or minimized window stops painting (GPUI stops its display link), so no ack goes out
  and the stream stalls by itself. Chromium still renders the page: about 50% of one core on an
  animated page with sh1ft hidden (measured once, 2026-12-21). An app that cannot be seen now
  stops the screencast of its panes (`set_app_seen`). Measured 2026-12-23 on the animated page,
  Chromium's process tree, a loaded machine (load 4 to 9), 3 runs of 5 s: screencast running
  39 to 40% of one core, whether acknowledged or stalled; no screencast 13 to 14%.
- Measured once (2026-12-21), over 5 minutes with one visible pane at 60 fps: sh1ft 260.5 to 261.2 MB, no leak;
  CPU about 27% (sh1ft) and 45% (Chromium tree) of one core.

## Owner and agents

- The owner's input goes ahead of every waiting agent command. A mouse move queued behind
  another one replaces it (`browser/view.rs`, `send`), so a fast pointer never builds a backlog.
- An owner click on a link during an agent `goto` ends that `goto` as `net::ERR_ABORTED` (seen once in review, 2026-12-21).
- `cmd-alt-enter` (`toggle_control`) takes the page from the agents or gives it back
  (`cmd-shift-enter` is zoom). While the owner has control, agent commands that act on the page
  fail with `owner_has_control`; screenshots still work.
- `eval` is refused the same way; `snapshot`, `find`, screenshots and the log readers still work.
- Page dialogs are dismissed at once and reported in the agent's next answer that succeeds
  (`Dialog dismissed:`, 16 at most, then `N more dialogs dismissed`). The bug line leaves them
  out (owner decision, 2026-12-23): that line already names each one. They still count in the
  gesture's chip in the pane (`NewCounts.dialogs`).
- **Bodies of the owner's requests.** A request sent while the owner has control, or in the
  second after the owner gives it back (a form sent just before the give-back reaches the log
  a few milliseconds later), is marked `owner_control`, and so is every redirect hop after it.
  A `reload`, `go-back` or `go-forward` onto the page a form of the owner's answered sends that
  form's body again (Chromium's `Page.reload` does not ask): the logs keep the addresses of the
  owner's document posts (the newest 64, gone with the logs), and a later document post to one
  of them is marked too, an agent's own form to the same address included.
  `request <n>` never reads its bodies, for the agent or for the pane's panel: `Request body:
  <hidden, sent while the owner had control>` when it had one, `Response body: not available
  (hidden, sent while the owner had control)`. Its headers still print, masked as any. A new
  page of the task starts unmarked (a browser that crashed under the owner's control).
  Requests the page sends by itself meanwhile are marked too. The owner's input without
  taking control is not covered (owner decision, 2026-12-23).
- Page content is untrusted: see [risks](../risks.md).

## Bugs in the pane and the sidebar

- Each gesture in the history keeps the sum of the counts its answer carried (`Gesture.bugs`,
  every field of `new`); its chip shows it in red (`● 2`), a folded chip the sum of its
  gestures'.
- The strip's right end holds the page's bugs since its last navigation
  (`browser/overlay.rs`, `with_bugs`): one chip for the console's errors (`● 1 erreur`, from
  `page_bugs` less `bug_requests`), then the newest failed requests (`● 500 /api/session`,
  `● échec /health` for a load that failed: the URL's path only, one plain line, 40
  characters), three chips in all, the rest as `+N`. They are read again once per answer, on
  the owner's gestures and navigations, and when the page's title or address changes, not as
  events arrive: an error raised by the owner's click can show only at the next command.
- The gesture's count and the page's bugs are different windows. A command answers when the
  page's `load` fires; the page's own fetches often fail after that, so they are counted on the
  next command. Measured once (2026-12-23, a page with one `console.error` and fetches answered
  500, 503, 502, 404): `open` carries 1 error, the following `reload` carries 5 failed
  requests (the first load's 4 fetches, and Chromium's `/favicon.ico` 404), while the chips and
  the sidebar, since the reload's navigation, show 1 error and that load's 4 requests (the
  favicon is cached, not asked again).
- **Chromium's own favicon is no bug** (owner decision, 2026-12-23). Chromium 159 asks for
  `/favicon.ico` by itself after a document loads, as type `Other` (`Sec-Fetch-Dest: image`).
  A failure of it is listed by `requests` but never counted (`RequestEntry::is_bug`): a site
  without a favicon would show one failed request that is no bug of the page. An icon the page
  names elsewhere (`<link rel=icon href=/icons/x.png>`), or a `fetch` of `/favicon.ico`, still
  counts.
- A click on a bug chip opens a text panel over the frame: the errors the chip counts
  (`report::page_errors`: `console error` without Chromium's `Failed to load resource` lines,
  whose requests have their own chips), or `request <n>` as the CLI prints it (a body too long to print is only counted; no file is written), escaped
  with `text::clean`, cut at 20,000 characters with the command that prints all of it, read off
  the UI thread (a request's bodies wait 5 s at most). While it is open the page gets no mouse
  input; Escape or a click outside closes it, and neither reaches the page.
- The sidebar's thumbnail is followed by `● N`, the task's `page_bugs`, read at each render;
  nothing at zero, nor once the logs ended.

## Commands

`sh1ft browser help` is the list, printed without the app (`crates/sh1ft-cli/src/args.rs`):
`open [url]`, `goto <url>`, `reload`, `go-back`, `go-forward`, `snapshot [target] [--depth N]
[--filename F]`, `find <text>`, `screenshot [target] [--full-page] [--filename F]`, `eval <js>
[target]`, `console [level] [--all] [--clear]`, `requests [--filter TEXT] [--static] [--all]
[--clear]`, `request <n>`, `resize <width> <height>`, `close`. Every one takes `--intent`,
`--timeout` and `--json`. The intent is shown to the owner over the page. A `goto` retries a refused connection
for 30 s, so a dev server still starting is waited for. Its retries, the load and the final
read of the page share one deadline: its timeout plus those 30 s (`Page::navigate`), within the
call's budget (`BrowserCommand::budget`).

How the window runs them (`crates/sh1ft/src/window/browser_commands.rs`, `rules`):

- `snapshot`, `find`, `screenshot` and `eval` start the browser if needed and count as use (idle
  stop); a thumbnail is taken after them. `console`, `requests` and `request` never start one,
  answer `no_browser` while the task has no logs, leave the idle clock alone and take no
  thumbnail.
- Every answer, a failure's and a `close`'s too, carries the bug counts since the task's previous command
  (`new`); the CLI prints them as the last line (`New since last command: 1 console error, 1
  failed request (run sh1ft browser console, requests)`), a failure's after its detail on
  stderr.
- Output order: `Page: <url> - <title>`, the command's text, `File: <path>`, the restart line,
  the dismissed dialogs, the bug line. A failure prints its reason, then the detail.
- Files go to the task's files folder unless `--filename`: `snapshot-r<n>.yml` (`-part` for a
  target), `screenshot-<n>-<target>.png`, `eval-<n>.json` for a value over 20,000 characters,
  `response-<n>.<ext>` for a response body. A snapshot over 40,000 characters is cut with a note
  naming its file; `find` prints 50 matches at most and writes the snapshot only when it cuts
  (`N more matches in <path>`).
- A `stale_ref` failure carries the page's current snapshot (cut like any) in its detail, with
  its `File:` line.
- Every page-chosen string goes through `sh1ft_api::text::clean` (C0 and C1 controls but `\n` and
  `\t`, and the Unicode format characters, bidi overrides included, written `\u{..}`) in the
  answer and in each file; the `Page:` line and dialogs are one line (`text::one_line`: `\n`,
  `\r`, tabs, U+2028 and U+2029 as spaces), in the app and in the CLI alike. `--json` goes through
  `text::escape_json`, which writes the same set as `\uXXXX`.
