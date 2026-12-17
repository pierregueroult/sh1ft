# sh1ft as a harness for terminal agents

Date: 2026-12-16 - Status: approved by the owner on 2026-12-16 (vision and foundations; each
workstream gets its own design before it is built)

## Intent

sh1ft so far is a terminal manager that happens to host agents: it knows an agent only through the
OSC 7501 status the agent prints. The owner wants sh1ft to become a real harness around terminal
agents (Claude Code first, Codex and Mistral Vibe too), while staying a terminal.

Agents keep running in their terminals, as today. sh1ft gives them, and the owner, capabilities a
bare terminal does not have: show a diff, open a merge request, test the work in a real browser,
and a coordinating agent that drives the others. The unit the owner thinks in is a task (an agent,
its branch, its status, its diff), not a pane: the terminal becomes the place where a task lives.

## Goals

1. **Shared tools.** Every capability is one tool, usable three ways: by the owner from the UI
   (palette, shortcut, sidebar), by the owner from a shell, and by any agent from its terminal.
2. **Diff and merge request.** Show what an agent changed; open the merge request on GitLab, then
   GitHub.
3. **A task view.** The sidebar and the center are organized around tasks: agent, branch or
   worktree, status, diff size. The terminal is the detail view of a task.
4. **An embedded browser** any agent can drive to test its work, shown live in a sh1ft pane.
5. **A coordinator agent** that does not write code. Its tools are sh1ft's: start an agent on a
   task, read its screen, answer it, show a diff, open a merge request, test in the browser.

## Non-goals

- No chat view, no dashboard that replaces the terminals, no app beside the terminal.
- No work while sh1ft is closed: triggers, the coordinator and agents run only while the app runs.
- Session restore (layout plus `claude --resume`) is a lead for later, outside these workstreams.

## Anti-goals

- **The coordinator, or any agent through sh1ft's tools, never does anything irreversible or
  visible to other people without the owner**, except opening a merge request, which the owner
  allows explicitly. Merging is always the owner's own act. Force push, deleting a branch,
  closing someone else's merge request, a public comment on GitLab: all ask first.
- **Opening a merge request includes committing and pushing the task's own branch** (owner's
  choice, 2026-12-16): an agent can go from its work to an open merge request alone, since the
  merge request is where the owner reviews before merging. The agent commits with `git` itself;
  sh1ft's merge request tool pushes and opens but never commits for it (owner's choice, same day).
  Never a push to the default branch, never a force push.
- A capability that only an agent, or only the UI, can reach.

## Constraints

- One `.dmg`, nothing else to install ([0003](../../architecture/decisions/0003-single-dmg-distribution.md)).
  The browser's Chromium ships inside the app: about 150 MB more, accepted by the owner.
- GPUI cannot render a web page: the browser is a headless Chromium whose frames sh1ft paints.
- The client speaks the herdr-core protocol itself and never links the crate
  ([0002](../../architecture/decisions/0002-client-speaks-the-core-protocol.md)).
- herdr-core already lets a terminal start child terminals (`parent`, `children_of`), label them
  (`labels`), send them input (`terminal.send`) and subscribe to their events (`events.subscribe`). The
  coordinator builds on that; sh1ft adds what the core lacks (diff, merge request, browser, UI).

## Lifecycle change (new architecture decision)

Today the client is disposable: closing sh1ft leaves every terminal running in herdr-core. The
owner finds that unclear and reverses it:

- **Cmd+Q, or closing the last window, stops every terminal.** If an agent is `working` or
  `blocked`, sh1ft asks first ("2 agents are still working, quit anyway?").
- **A crash keeps the terminals** in herdr-core, and the next launch reattaches them. The core
  becomes a safety net, not a feature.
- Pinned terminals are recipes already and are unaffected.

This is recorded as decision `0005` in `docs/architecture/decisions/`, and `overview.md` and
`integrations/herdr-core/lifecycle.md` are updated, in the first workstream.

## Approaches: how an agent reaches sh1ft's tools

1. **A `sh1ft` command in every pane** (`sh1ft diff`, `sh1ft mr open`, `sh1ft browser open <url>`).
   Works with every agent and in any shell, hooks can call it. No typed tools: agents learn it
   from a skill (replaced by a session start hook running `sh1ft context`:
   [agent context](2026-12-17-agent-context-design.md)).
2. **An MCP server from sh1ft, wired into agents started by sh1ft.** Typed tools, discovered
   automatically, under the agent's own permissions. Not usable from a shell.
3. **Both, on one core (chosen).** sh1ft serves a local API; the command and the MCP server are
   thin layers over it. A bit more work at first, nothing done twice.

The owner picked 3, with the command first (testable by hand at once) and the MCP layer when the
coordinator arrives.

**Where the API lives: inside the sh1ft app (chosen)**, not a separate always-on process. It
follows from the lifecycle change: nothing runs while sh1ft is closed, so nothing needs to outlive
it.

## Coordinator

- An agent in its own terminal, with its own skills (sh1ft's tools), not the coding agents' ones.
- **Woken by:** an agent changing status (OSC 7501), the owner talking to it, a GitLab issue
  (assigned to the owner; the exact rule is left to its design).
- **Acts on its own** within the anti-goals above: full trust except merge and anything
  irreversible or visible to others.

## Workstreams, in order

1. **API, command, diff, merge request.** The local API inside the app, the `sh1ft` command in
   every pane, a diff view, opening a merge request on GitLab (GitHub after). Includes the
   lifecycle change and decision 0005.
2. **Task view.** Tasks as the unit of the sidebar and the center. The sidebar already has an
   Agents view to build on.
3. **Embedded browser.** Bundled headless Chromium, driven by agents through the API, its frames
   shown in a pane.
4. **Coordinator and MCP layer.** The MCP server over the API, the coordinator agent and its
   triggers, GitLab issues included.

Each workstream gets its own design in `docs/superpowers/specs/` before it is built.

## Builder's calls (made while writing, open to the owner's correction)

- **Caller identity from day one.** Every API request carries who is calling (the pane's core
  terminal id, or "owner" from the UI), even though workstream 1 enforces nothing with it yet.
  The trust rule of workstream 4 is enforced by the API on that field; retrofitting it later would
  break the wire format.
- **Diff base.** "What an agent changed" is its branch against the merge-base with the default
  branch, plus uncommitted changes. A task maps to a branch (and its folder) from workstream 1, so
  two agents in one repo do not share a diff.
- **Quitting.** Stopping a terminal is what closing a terminal window does (SIGHUP); files an agent
  already wrote stay on disk. On a clean quit herdr-core exits too and sh1ft records it, so the
  next launch reattaches only after a crash. Detailed in decision 0005.
- **Reaching the API.** The socket path is the stable one under the app's run folder, so terminals
  that survive a crash still reach the next launch. The `sh1ft` command ships in the bundle and
  sh1ft puts it on the `PATH` of the shells it opens: it exists only inside sh1ft panes, nothing is
  installed system-wide ([0003](../../architecture/decisions/0003-single-dmg-distribution.md)).

## Left to each workstream's design

- What the diff view looks like (pane, overlay, comments sent back to the agent): the owner has
  no settled view yet.
- The API's transport and authentication (a Unix socket under the app's run folder is the
  obvious start), how a pane learns where it is (an environment variable such as
  `SH1FT_SOCKET`), and how the command tells which task is calling.
- GitLab authentication and which instance; the GitHub integration's timing.
- Whether a task always gets its own worktree.
- How the coordinator's trust rule is enforced (by sh1ft's API refusing the gestures, not only by
  the coordinator's prompt).
- The caller's identity must be proven, not declared: any process of the same user can reach the
  socket, and a pane must not be able to claim to be the owner. Candidates: a per-pane token that
  sh1ft injects into the shell's environment, or the caller's PID through `LOCAL_PEERPID`; the
  socket stays in a 0700 folder.
