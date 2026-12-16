# Lot 1 - local API, `sh1ft` command, diff and merge request

Date: 2026-12-16 - Status: approved by the owner on 2026-12-16, first workstream of the
[agent harness vision](2026-12-16-agent-harness-vision-design.md)

## Intent

The first shared tools of the harness. An agent finishing its work, or the owner looking at it,
can see what changed, comment on it and send the comments back to the agent, then open the merge
request, without leaving sh1ft. Every gesture goes through one local API, reached by the UI and by
a `sh1ft` command available in every pane, so the coordinator and the MCP layer of later lots
reuse it as is.

The heart of the diff is the review loop: the owner comments, the agent fixes, the owner looks
again.

## Goals

1. **Lifecycle change.** Quitting sh1ft stops the terminals; a crash keeps them (decision 0005).
2. **Local API** inside the app, with a proven caller identity.
3. **`sh1ft` command** in every pane: `sh1ft diff`, `sh1ft mr open`.
4. **Diff view**: a native pane, read-only, keyboard-driven, with line comments sent back to the
   agent.
5. **Merge request** on GitLab: push the task's branch and open the merge request.

## Non-goals

- GitHub (next lot of the integration), the MCP layer, the task view, the browser, the
  coordinator.
- Editing code in the diff, staging hunks, resolving conflicts.
- GitLab discussions: comments go to the agent, never to GitLab.
- Merging, from anywhere.

## Anti-goals

- The API never pushes to the default branch, never force pushes, never merges, whoever asks.
- A pane can never act as the owner.
- A diff that freezes the UI on a large repository.

## Approaches

**GitLab access** (owner's choice: 3)

1. sh1ft calls GitLab's REST API with a token stored in the macOS Keychain. Self-contained, one
   more token to paste.
2. sh1ft drives `glab` (and later `gh`) when installed. Nothing to set up for the owner, but an
   outside tool to install for anyone else, against
   [0003](../../architecture/decisions/0003-single-dmg-distribution.md).
3. **Chosen:** 1, plus on first use an offer to reuse the token `glab` already holds for that
   host, if it finds one.

**Git** (builder's call, not contested): sh1ft runs the system `git` rather than a Rust library,
so the owner's config, hooks and credentials (for the push) apply exactly as in a shell. Agents
need `git` anyway.

**API transport** (builder's call, not contested): a Unix socket in sh1ft's private run folder,
and a per-pane token in each shell's environment that proves who calls.

## Design

### Lifecycle (decision 0005)

- `Cmd+Q`, or closing the last window: if a pane reports `working` or `blocked`, sh1ft asks first
  ("2 agents are still working. Quit anyway?"). Then it stops every terminal (what closing a
  terminal window does: SIGHUP through the core) and stops herdr-core.
- sh1ft writes a clean-quit marker in its run folder. On launch, no marker means the last run
  crashed: sh1ft reattaches the terminals still alive in the core, as today. A marker means
  there is nothing to reattach; the marker is removed.
- Pinned terminals are recipes and do not change.
- `docs/architecture/overview.md` ("the client is disposable") and
  `docs/integrations/herdr-core/lifecycle.md` are updated in the same change.

### Local API

- A Unix socket `api.sock` in the run folder already used for the core (mode 0700, checked as
  today); the socket itself 0600.
- **Every shell sh1ft opens** gets `SH1FT_SOCKET` (the socket path) and `SH1FT_TOKEN` (a random
  token for that terminal), next to the existing `SH1FT_TERMINAL=1` (`window.rs`, `RunRequest.env`).
- The app keeps the token to terminal map. **Tokens survive a crash**: the terminals that are
  reattached still hold their old token, so the map is kept in a 0600 file in the run folder (or
  tokens are derived from a secret kept there; builder's call). A request without a known token
  is refused.
- The owner's own gestures in the UI call the same handlers in-process, with the identity "owner".
  The identity "owner" is never reachable through the socket.
- Wire format: one JSON request per line, one JSON reply per line (`method`, `params`, `token`;
  `result` or `error` with a stable code). Versioned by a `version` field in a `hello` method, so
  the MCP layer and the command can check it.
- Methods in this lot: `hello`, `diff.show` (open the diff view for the caller's task),
  `diff.get` (the diff as data, for agents), `mr.open`.
- Every request carries its caller; every refusal states which rule refused it.

### Task, minimal

There is no task view yet. In this lot a task is a terminal plus the git repository of its
current folder (the core's `cwd`) and the branch checked out there. The caller of `sh1ft diff`
or `sh1ft mr open` is the task; from the UI, the focused pane is.

**Diff base**: the branch against its merge-base with the default branch (`origin/HEAD`, else
`main` then `master`), plus uncommitted changes, plus untracked files shown as added. On the
default branch itself: the uncommitted changes only.

### `sh1ft` command

- Ships in the bundle (`Contents/Helpers/bin/sh1ft-cli`, a small binary of its own crate). At
  launch sh1ft links `<run folder>/bin/sh1ft` to it (to `target/<profile>/sh1ft-cli` in a dev
  build) and prepends `<run folder>/bin` to the `PATH` of the shells it opens: the command exists
  only inside sh1ft panes, nothing is installed system-wide.
- `sh1ft diff`: opens the diff view next to the caller's pane. `sh1ft diff --print`: prints the
  diff (unified) for an agent that wants to read it.
- `sh1ft mr open [--title T] [--description D] [--draft]`: see below. Prints the merge request
  URL.
- `--json` on every subcommand for agents; human output by default. Exit code 0 on success,
  non-zero with the refusal's rule otherwise.
- Outside a sh1ft pane (no `SH1FT_SOCKET`): a clear error, exit non-zero.

### Diff view

```
┌ fix-sidebar · claude · done ──────────────────── +9 -3 ┐
│ ▸ crates/sh1ft/src/sidebar.rs   +7 -2                  │
│   crates/sh1ft/src/window.rs    +2 -1                  │
├────────────────────────────────────────────────────────┤
│ @@ -42,6 +42,11 @@ fn render_row                      │
│ -    let label = task.name();                          │
│ +    let label = task.name().truncate(32);             │
│   ● comment: keep the full name on hover               │
└────────────────────────────────────────────────────────┘
  j/k file · n/p hunk · c comment · r send to agent · m open MR · g refresh
```

- A native pane in the split tree, next to the task's terminal. The layout leaf today is a
  terminal id (`Layout::Leaf(String)`); it gains a diff kind (builder's call on the shape). A diff
  pane is not restored across relaunches.
- Header: branch, agent and status (from OSC 7501), totals. A file list, then the hunks of the
  selected file, with syntax-neutral coloring from the terminal theme (added, removed, context).
- Keys (actions in the keymap, both keyboard modes, listed in the palette): file next and
  previous, hunk next and previous, comment on the line under the cursor, send, open MR, refresh,
  close. Mouse: click a file, click a line to comment.
- **Comments** are kept in the view until sent. `r` sends them all to the agent's terminal with
  `terminal.send`, as one bracketed paste followed by Enter:

  ```
  Review comments on your changes:
  - crates/sh1ft/src/sidebar.rs:44 (+ let label = task.name().truncate(32);)
    keep the full name on hover
  ```

  Then the comments are cleared and the view stays open. Sending to a terminal that is `working`
  asks first.
- The diff is computed off the UI thread. Over 5,000 changed lines or 300 files, the view shows
  the file list and loads a file's hunks on demand; binary files show as "binary".
- Refresh is manual (`g`) and automatic when the task's status moves to `done`.
- **Entry points:** `sh1ft diff` from a pane; a palette action "Show diff" on the focused pane; a
  "diff" control on rows in `done` state in the sidebar's Agents view.

### Merge request

`mr.open`, from the command or `m` in the diff view, on the caller's task:

1. Refuses when the branch is the default branch, when there is no `origin` remote, or when the
   host is not a GitLab one sh1ft has a token for (then it says how to add one).
2. **Does not commit.** With uncommitted changes, it refuses and says so. The agent commits with
   `git` itself, which the vision allows; from the UI, the refusal offers to send "commit your
   changes" to the agent.
3. Pushes the branch with `git push -u origin <branch>` (never `--force`, never the default
   branch).
4. If a merge request from that branch is already open, returns its URL instead of a new one.
5. Opens the merge request against the default branch. Title: `--title`, else the subject of the
   branch's only commit, else the branch name. Description: `--description`, else the list of the
   branch's commit subjects. `--draft` marks it draft.
6. Shows a notice in the header with the URL; `Cmd`+click opens it in the browser.

**GitLab access:**

- The host and project path come from the `origin` URL (SSH or HTTPS), so self-hosted instances
  work.
- Tokens per host in the macOS Keychain (service `dev.sh1ft.gitlab`, account = host). A settings
  entry adds, replaces or removes one; the token is never written to a sh1ft file or a log.
- First use on a host without a token: if `glab`'s config holds a token for that host, sh1ft
  offers to copy it to the Keychain (one confirmation). It reads `glab`'s config file only, never
  runs `glab`.
- Calls: find open merge requests by source branch, create one. HTTPS only, the instance's
  certificate checked by the system.

## Testing

- Unit: diff parsing and the large-diff limits, comment formatting, the refusal rules of
  `mr.open`, token checks (unknown, missing, "owner" through the socket), `origin` URL parsing.
- Integration: a temporary repository with a bare `origin`, a branch with commits and
  uncommitted files, against the real `git`; a local HTTP stub standing in for GitLab (no real
  instance in tests). The lifecycle against an isolated core, as `crates/sh1ft/tests/core.rs`
  does: clean quit leaves nothing, a killed client leaves terminals to reattach.
- End to end before the commit, on an invented repository and a throwaway GitLab project (never a
  client one): run an agent in a pane, `sh1ft diff`, comment, send, see the agent receive it,
  `sh1ft mr open`, see the merge request.

## Calls made after the builder check (open to the owner's correction)

- **Which folder is the task's.** The `sh1ft` command sends its own working folder with every
  request, so an agent that `cd`'d into a worktree gets that worktree. From the UI, the folder the
  core reports for the terminal. Outside a git repository, or on a detached HEAD: refused.
- **Clean quit.** sh1ft kills each terminal (`terminal.kill`), then stops the core: nothing is
  parked for the next start. A diff or a push in flight is awaited (10 s at most) before the
  terminals die. sh1ft has one window, so "last window" and "the window" are the same.
- **A token is a task.** Any process in a pane holds that pane's token and acts as its task, like
  the shell itself does. A request acts only on the task of its own token: no target parameter in
  this lot.
- **A diff pane follows its terminal** by id: it reads the status from the workspace, refreshes on
  `done`, and when the terminal is gone it says so and disables send and open MR.
- **GitLab token.** Scope `api`, stated in the settings entry. When `glab` keeps its token in the
  system keyring instead of its config file, there is no offer: the owner pastes one.
- **`diff.show` from the command** returns the pane it opened (`{"opened": true}` with `--json`).

## Left to the builder

- The shape of the diff leaf in `Layout`, the crate split (`sh1ft-api`, `sh1ft-cli` or similar),
  the token store's shape.
- New crates (HTTP client, Keychain access, YAML for `glab`'s config): pick well-maintained ones
  and list them in the plan for the owner to approve.
- Exact wording of notices and refusals.

## Hardening from the design audits

- **The folder is bound to the token.** The app accepts the folder the command sends only when it
  belongs to the same repository (same `git rev-parse --git-common-dir`, so any worktree of it) as
  the one bound to the token: the repository of the terminal's spawn folder, else of its first
  request that names one. Anything else is refused. A pane cannot point `mr.open` at another
  repository, and an agent in a worktree of its repository still can.
- **Comments are sanitized before `terminal.send`.** Quoted code lines and file names come from an
  untrusted repository: every control character (C0 except tab, ESC, C1) is removed, so a line
  holding `ESC [201~` cannot break out of the paste and run a command.
- **`git push -u origin -- <branch>`**: the `--` keeps a branch name starting with `-` from being
  read as an option.
- **Untracked files are bounded**: over 1 MB a file shows as "too large", and untracked files
  count toward the large-diff limits.
- Wording: "stopping a terminal" in the lifecycle section is `terminal.kill`, as in the clean quit.
