# Spike 05 - The CDP behaviors of step 2, and the injected script's cost

Date: 2026-12-22 - Code: `crates/sh1ft-browser/tests/cdp_checks.rs` (kept: the checks guard the
next Chromium pin) - Result: **two differences for the owner**: an iframe session refuses the
`Security` domain (certificate errors of every frame come to the page's session instead), and a
full snapshot of the 5,000-row page takes about 600 ms in the page, above the 500 ms target. The
other three behaviors are as the design assumes, and the script costs well under 50 ms. The owner
ruled on both the same day and the gate passed (see "Decision").

## Question

Step 2 of the [embedded browser design](../superpowers/specs/2026-12-18-embedded-browser-design.md)
builds on four CDP behaviors of the pinned Chromium and on a cost target for Playwright's
injected script ([spike 04](04-playwright-injected-script.md)). Before any engine code:

1. Do cross-origin iframes attach as their own target, on which session, and does
   `Runtime.runIfWaitingForDebugger` let them load?
2. On which session is `Security.certificateError` of a cross-origin iframe raised, and is
   `Security.setOverrideCertificateErrors` accepted on an iframe session?
3. Does `Page.addScriptToEvaluateOnNewDocument {worldName: "sh1ft", runImmediately: false}`
   create a world named `sh1ft` in every frame of its target?
4. Does `Network.getResponseBody` fail once a new document commits, and with which message?
5. What do the script and a full snapshot cost (targets: script under 50 ms, snapshot under
   500 ms)?

## Setup

- Chromium: the pinned ungoogled-chromium `159.0.8154.107-1.1` (`xtask/chromium.toml`), headless
  on the pipe with step 1's flags, driven by raw `Cdp` (no product code).
- A harness in the test file does what the design's pump would: browser-level
  `Target.setAutoAttach {autoAttach: true, waitForDebuggerOnStart: true, flatten: true}`; on each
  `attachedToTarget` of a page or an iframe, `Security.enable`,
  `Security.setOverrideCertificateErrors`, `Page.enable`, `Page.setLifecycleEventsEnabled`,
  `Runtime.enable`, the world's registration (source `globalThis.__sh1ft = 1`) and the same
  `setAutoAttach`, each answer recorded; then `Runtime.runIfWaitingForDebugger` on every attached
  session, whatever failed before. Certificate errors are answered `continue` on the session that
  raised them (only test hosts are loaded).
- Fixtures (invented content, "Hôtel Brumelonde"): `frames.html` on `http://127.0.0.1:<port>`
  holds a same-origin `iframe` (`frames-child.html`) and a cross-origin one whose URL comes from
  `?cross=` (`http://localhost:<port>/...` or `https://localhost:<tls port>/...`, two sites under
  site isolation); `rows.html` builds 5,000 table rows of invented bookings with a script at
  parse time (7 cells each, the last a link). HTTPS comes from `openssl s_server` on a
  self-signed certificate for `localhost`, made at test time.
- The script for the measure: `playwright-core-1.66.1.tgz` from npm, sha512
  `94fe5e7c...1f124102` as pinned; the literal after the module comment
  `// packages/playwright-core/src/generated/injectedScriptSource.ts` in `lib/coreBundle.js`,
  escapes decoded as the spec's `cargo xtask playwright` will: 333,862 characters, sha256
  `c4a5431a065449d30ad2c2cfa4e886cdeb9911671f945463c77a917f2588adbe`, the pin. Kept in a scratch
  folder, never in the repository. Evaluated in the `sh1ft` world with the design's wrapper and
  options (`frameSeq: 0`).
- Machine: Apple M3 Pro, under load from other work (load average 10 to 18 during the measures).

## Results

1. **Attach: as assumed.** The cross-origin iframe attaches once, on its page's session
   (`targetInfo.type == "iframe"`, `parentFrameId` the page), never at browser level. Browser
   level reports pages and workers only: it also attached the service worker of a component
   extension the build ships (`chrome-extension://admccjkmockfdflocgggjfgdacdodkdf/background.js`),
   waiting for the debugger like the rest, so running every attached session matters. After
   `runIfWaitingForDebugger`, the iframe's `Page.loadEventFired` comes on its session and its
   `document.title` is the fixture's. The same-origin iframe stays in the page's target.
2. **Certificates: not as the design's install assumed.**
   - An iframe session refuses `Security.enable`: `Command can only be executed on top-level
     targets` (-32000); `setOverrideCertificateErrors` then answers `Security domain not
     enabled`. The rule cannot be installed on an iframe session.
   - It does not need to be: the error of the cross-origin iframe is raised on the **page's**
     session, with the iframe's URL (`ERR_CERT_AUTHORITY_INVALID`), and `continue` there loads
     the iframe's document. A later navigation inside the out-of-process iframe (its own
     `location.href` to another port, a new certificate) raises its error on the page's session
     too, and loads the same way.
   - The rest of the iframe install (`Page`, `Runtime`, the registration, `setAutoAttach`)
     succeeds.
   - **A waiting certificate error is dropped when anything commits in the page** (found while
     chasing a flaky run, see "The dropped certificate error" below).
3. **World: as assumed.** After the load, the page's `Page.getFrameTree` holds the main frame
   and the same-origin iframe; the cross-origin iframe is only in its own session's tree (3
   frames in all). Each has an `executionContextCreated` with `auxData.type == "isolated"` and
   `name == "sh1ft"`; `__sh1ft` is `1` there and `undefined` in the frame's default context. The
   page's first `about:blank` document, which existed before the registration, gets no `sh1ft`
   world (`runImmediately: false`).
4. **Bodies: as assumed.** With `Network.enable` (`maxTotalBufferSize` 52,428,800,
   `maxResourceBufferSize` 10,485,760, the plan's values), the body of `index.html` is there after its
   `loadingFinished`; once `title.html` has loaded in the same page, `getResponseBody` of the
   old `requestId` fails with `No resource with given identifier found` (-32000).
5. **Cost**, 7 runs of each, interleaved, a fresh document each time, times around the CDP call
   (pipe included) unless said:

   | Measure | Test build (median / max) | Release build (median / max) |
   | --- | --- | --- |
   | Script, `index.html` | 11.9 / 19.3 ms | 3.4 / 13.2 ms |
   | Script, `rows.html` | 11.6 / 33.8 ms | 4.3 / 12.4 ms |
   | Snapshot, `rows.html`, round trip | 688.8 / 770.9 ms | 650.3 / 678.9 ms |
   | Snapshot, `rows.html`, in the page | 606.9 / 688.2 ms | 599.4 / 625.9 ms |
   | Settle after `load`, `rows.html` | 129.9 / 252.8 ms | 142.6 / 218.6 ms |

   The snapshot is 1,842,482 characters. Other runs of the same test gave the same picture
   (snapshot in the page 577 to 718 ms median; one run under heavier load reached 928 ms round
   trip). The first run of each series, before V8 can reuse a compilation of the same source,
   stayed at 13 to 23 ms for the script.
   - **Script: within target** (under 50 ms everywhere, cold run included). The test build's
     extra 8 ms is most likely its own unoptimized JSON encoding of the 334 KB expression.
   - **Snapshot: above target**: about 600 ms in the page, 620 to 700 ms with the transfer, for
     5,000 rows. The time is spent inside `ariaSnapshot` itself (measured with
     `performance.now()` around the call in the page), not in CDP.
   - **Settle**: right after `load`, the renderer is still laying out the 5,000 rows, and a
     `Runtime.evaluate` of `0` takes 50 to 290 ms. The first command after an `open` on a large
     page waits that long whatever it does; it is not the script's cost, and the measure counts
     it apart.

## The dropped certificate error

The first version of the certificate check failed about 1 run in 5 to 30 ("no iframe target").
Investigated on 2026-12-22, test code only, a fresh Chromium per run, one variable at a time.

- **What a failing run shows** (timestamps from the harness): the page's session gets
  `Security.certificateError` for the iframe; within about 0.1 ms the same-origin sibling iframe
  commits (`Page.frameNavigated`); our `continue`, sent 0.1 ms after the error, is refused with
  `Unknown event id: 1`; the iframe's document request ends in `Network.loadingFailed
  {canceled: true, errorText: "net::ERR_ABORTED"}`, the iframe stays on its initial empty
  document with no target, and the page's `load` fires anyway.
- **Counts** (15 runs each unless said):

  | Variant | Failed |
  | --- | --- |
  | `frames.html` with the same-origin sibling, answer at once | 6 of 30 |
  | the same page without the sibling | 0 of 40 |
  | without the sibling, answer delayed 1 s | 0 |
  | without the sibling, answer delayed 1 s, a same-origin iframe appended at +300 ms | 15 |
  | the same, `history.pushState` at +300 ms instead | 15 |
  | the same, a plain DOM change (`<p>` appended) at +300 ms instead | 0 |

  With the injected iframe, the waiting iframe stops loading about 12 ms after the sibling's
  commit, long before our answer: the commit is the cause, not the answer's delay.
- **Ruled out**: the order between the iframe target's attach or `runIfWaitingForDebugger` and
  our answer (no iframe target exists in a failing run: the request dies before any commit); an
  out-of-process frame swap (same reason); a second error with a new `eventId` (none ever comes);
  the TLS server (it answered `curl -k` with 200 at that moment); the answer's latency alone
  (a 1 s delay with nothing committing never fails).
- **Root cause**: while a certificate error waits for its answer, any navigation that commits
  in the same page, a subframe's new document or even a same-document `pushState`, makes Chromium
  cancel the waiting request and forget the error. Chromium's source is not vendored, so the line
  that does it is not quoted; the behavior is pinned by
  `a_commit_in_the_page_drops_a_waiting_certificate_error`, which also checks that loading the
  frame again raises a new error that loads it.
  No order of our calls removes it: the window is between Chromium raising the error and our
  answer reaching it, and the page's own commits are not ours to order.
- **The checks**: `a_certificate_error_in_a_cross_origin_iframe_reaches_us` now loads
  `frames.html?same=0` (the cross-origin iframe alone), so it checks where the error arrives
  without the race; the race has its own deterministic test. 60 runs of the file in a row: 0
  failures (load average up to 55).
- **A later navigation inside a loaded out-of-process iframe**
  (`a_dropped_error_in_a_loaded_iframe_is_recovered_from_the_page`, removed with the recovery on
  2026-12-23): an iframe already loaded
  from a self-signed `localhost` URL sets its own `location.href` to a second one. Its
  `Page.frameRequestedNavigation` (`reason: scriptInitiated`) comes on the **iframe's own
  session**, with the iframe target's id as `frameId`; its certificate error on the **page's**
  session. A `pushState` in the page drops it the same way (`Unknown event id`, the iframe keeps
  its first document). `Page.navigate {url, frameId}` sent on the **page's** session is accepted
  for that out-of-process frame and loads it (a probe also saw the iframe's own session accept
  it, but only after the frame had loaded, not on a fresh drop: the rule uses the page's). For a first load, `frameRequestedNavigation`
  (`reason: initialFrameNavigation`) comes on the page's session (asserted in
  `a_commit_in_the_page_drops_a_waiting_certificate_error`).
- **Rule for Task 3** (the product's pump), superseded 2026-12-23: recovery removed, owner
  decision (see "Decision"). As first written:
  - answer certificate errors with nothing awaited before `handleCertificateError`, and await
    its reply in a task of its own;
  - the frame comes from one source: `Page.frameRequestedNavigation`, kept per frame id (its
    latest only), from the page's session and from each of its iframe sessions; the dropped
    error's `requestURL` must equal the kept `url` exactly;
  - on `Unknown event id` for an accepted local host, when the kept request is still that
    frame's latest and its `reason` is neither `formSubmissionPost` nor `reload`, navigate the
    frame again once with `Page.navigate {url, frameId}` on the page's session; its new error is
    answered like any other;
  - drop the kept entry when the frame commits (`Page.frameNavigated`), detaches
    (`Page.frameDetached`) or its session ends (`Target.detachedFromTarget`);
  - a second drop is left as it is (the frame stays empty), never retried in a loop; sh1ft's
    own `Page.navigate` of the main frame is not covered (not checked).
  Task 3's `a_dropped_certificate_error_is_recovered` must see at least one drop recovered.

## What it changes in the design

- **Certificates in a cross-origin iframe**: the rule is installed on page sessions only. An
  iframe's install is a page's minus `Security`; a refused `Security.enable` there must not
  count as a failed install. Certificate errors of every frame of a page, out-of-process ones
  included, come to the page's session, where the rule already answers them.
- **Snapshot cost**: 5,000 rows give about 600 ms against a 500 ms target. Ways the owner can
  choose between: accept it for pages that large (an agent's page is rarely 5,000 rows, and the
  answer is cut at 40,000 characters while the file holds the whole); keep the target but
  measure on an idle machine first; or cap the default snapshot (a default `depth`, or a row
  limit), which changes the output Playwright prints.

## Lessons

- An iframe session is not a page session: some domains are top-level only. Each domain the
  design enables on an iframe needs its answer checked, not assumed from the page's.
- Time measured right after `load` includes the renderer's own layout work; a cost measure has
  to settle the page first, or it charges the script for the page.
- A test build's JSON encoding is not free on a 334 KB expression or a 1.8 MB answer; a release
  build tells the product's cost.
- A flaky check is a finding until proven otherwise: this one was a real Chromium behavior the
  product would have met as an iframe that sometimes stays empty.

## Decision

The owner, 2026-12-22, gate passed:

- **Certificates**: the rule goes on page sessions only. An iframe session gets the page's
  install minus `Security.enable` and `Security.setOverrideCertificateErrors`; its certificate
  errors are answered on the page's session, where Chromium raises them.
- **Cost**: accepted. The target becomes a full snapshot of 5,000 rows in under 1 s (the script
  stays under 50 ms), re-measured in the `.dmg` at the end of step 2 (plan Task 11); above 1 s,
  back to the owner.

The owner, 2026-12-23: **a dropped certificate error is not replayed.** The recovery built in
Task 3 (navigate the frame again from sh1ft) sends a browser-initiated request with
`SameSite=Strict` cookies on behalf of whichever page caused the navigation, and the review
found no guard that closes it (a remote opener drives a local popup, a remote iframe in a local
page navigates itself to a local URL). The frame stays on its error; a reload fixes it.
