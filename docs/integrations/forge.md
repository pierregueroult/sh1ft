# GitLab: merge requests and tokens

How sh1ft opens a task's merge request (`sh1ft mr open`, `m` in a diff pane) and where its GitLab
tokens live. Spec: [lot 1](../superpowers/specs/2026-12-16-lot-1-api-diff-mr-design.md),
"Merge request" and "Hardening". GitHub comes in a later lot.

## Crates

- `crates/sh1ft-forge`: `parse_remote` (SSH, scp-like and HTTPS `origin` URLs, so self-hosted
  instances work), the `GitLab` REST client, the `TokenStore` trait with `KeychainStore` and
  `MemoryStore`, and `glab_token`.
- `crates/sh1ft-git`: `default_branch`, `is_dirty`, `origin_url`, `origin_push_urls`,
  `branch_subjects`, `is_pushed`, `local_branches`, `switch_branch`, `push` (system `git`, so
  the owner's credentials and pre-push hooks apply; never `main` nor `master`,
  `PROTECTED_BRANCHES`).
- `crates/sh1ft/src/api/mr.rs`: the `mr.open` steps (`mr::open`) and `ForgeAccess`, the token
  store plus a host-to-client factory, injected into the handler (`AppHandler::new`). The app
  uses `ForgeAccess::system()` (Keychain, `https://<host>/api/v4`); tests a `MemoryStore` and a
  stub on 127.0.0.1 through `GitLab::with_base` (feature `testing`).
- `crates/sh1ft/src/window/forge.rs` and `crates/sh1ft/src/diff/mr.rs`: the UI side (the offers,
  the notice with the URL, the palette's token input).

## `mr.open`

On the caller's task (the command's folder, checked against the token's repository). A pane
and the children it starts with `child.run` (theirs included) are one family with one
repository, kept in a record keyed by the root pane's token, which outlives that pane while a
member lives: the first any member binds is the family's, so no member can open a merge request
in another one. Each step's refusal code:

1. Folder: `not_in_repo`, `detached_head`, `outside_task`.
2. Local default branch, from the repository only (`origin/HEAD`, else `main`, else `master`),
   never from the request: `no_default_branch`.
3. On it, or on `main` or `master` whatever it says: `default_branch`. The agent controls
   `origin/HEAD` and the local branches, so the local default only refuses early and is the
   diff's base; it is never what decides the target or what may be pushed.
4. `origin` and a host and project read from its URL (`git remote get-url origin`, which expands
   `insteadOf`), and every one of its push URLs (`get-url --push --all`: each `pushurl`,
   `pushInsteadOf`) naming the same project path and host: `no_origin`, the message naming
   both. Two URLs of the same scheme (`http`, `https`, `ssh` with the scp-like form) must have
   the same host, port included for HTTP(S), so `http` against `https` or another HTTPS port
   is refused; only between SSH and HTTP(S) is the port left out. The scheme is compared
   without case (`HTTPS://` keeps its port). Else the branch would go to one project and the merge request be opened on
   another.
5. A token for that host: `no_forge_token`. The message says to add one in Settings, GitLab; it
   never reads nor offers `glab`'s token (that offer is the owner's, in the UI).
6. The project's default branch as GitLab says (`GET /projects/:id`, `default_branch`): on it,
   `default_branch`; GitLab unreachable or refusing, `forge`. It is the merge request's target
   and the branch `push` refuses.
7. Uncommitted or untracked changes: `uncommitted_changes`. sh1ft never commits or stages.
   This check runs after the GitLab project lookup of step 6: with GitLab down, a dirty tree
   answers `forge`, not `uncommitted_changes`.
8. An open merge request from the branch (in the project itself, not a fork): returned with
   `created: false`. Pushed first only when `refs/remotes/origin/<branch>` is not HEAD.
9. Else `git push -u origin -- refs/heads/<b>:refs/heads/<b>` (never `--force`, never GitLab's
   default branch, `main` or `master`): `git` with git's message. It runs with
   `-c protocol.ext.allow=never` (no `ext::` transport runs a command), but not with
   `core.fsmonitor=false` as the reads do: `-c` reaches the git commands of the owner's
   pre-push hooks, which run as in a shell.
10. Create against GitLab's default branch: `forge`. Title: `--title` unless blank, else the
   subject of the branch's only commit, else the branch name. Description: `--description`
   unless blank, else `- <subject>` per commit (`<local default>..HEAD`). `--draft` prefixes
   `Draft: `.

The answer is `{url, created, project}`, `project` being `host/path`: the agent controls
`origin`, so the command and the UI always print the project next to the URL. A GitLab refusal
(4xx with a `message`) reaches the agent as GitLab's message, already stripped of control
characters and of the token; other failures are fixed text.

All of it runs on a blocking thread with its own deadline of 120 s (the push runs hooks;
`diff.*` keep 30 s). Past it the caller gets `internal`; the push already started runs to its
end. One merge request at a time per work tree: another `mr.open` or `m` for it meanwhile gets
`busy`, until the blocking job really ends (not at the deadline). The job is counted
(`AppHandler::mr_jobs`) until it ends; the quit waits for it up to 120 s, the owner's own `m`
included, even when the socket could not be served (other API work: 10 s). As soon as the
quit's wait sees a merge request at work, even one started after the quit began, the window's
notice says "Waiting for the merge request push to finish…".

`sh1ft mr open` prints the URL on the first line, then `merge request created on <project>` or
`already open`; `--json` the raw result. Refusal messages lose their control characters before
they reach the terminal.

## In the UI

- `m` in a diff pane calls the same handler in-process as the owner (`ApiHandler` global). The
  header says "Opening the merge request…", then the refusal if any.
- Success: a notice at the window's bottom right (not the pane's header: a ruling of lot 1),
  "Merge request created on `<project>`" and the URL; `cmd`-click opens it with the system
  opener, `https://` URLs only; ✕ dismisses it.
- `no_forge_token` when `glab`'s config holds a token for that host: one question naming the
  host (none while the palette's token input is open: it stays); yes copies it to the Keychain
  under that host, then opens the merge request again.
- `uncommitted_changes`: one question; yes sends exactly "Please commit your changes." to the
  agent's terminal through `terminal.send` (never forced).
- The same notice says once, at launch, when the API socket could not be served.

## In the launcher

The palette's "Merge requests" group (`crates/sh1ft/src/palette/sources.rs`, `window/launcher.rs`):

- At each opening, for each open task's checkout and branch (`main` and `master` aside), the open
  merge request from that branch (`GET /projects/:id/merge_requests?source_branch=`, the lookup
  of `mr.open` step 8), only for a host the store lists (`hosts`, no secret asked) with a token.
- Off the UI thread, on at most 4 lookup threads alive at once for the session: each thread
  keeps its slot until it really ends; after 5 s its answer is given up (the request ends on its
  own, at the client's 30 s at most, its answer dropped). Answers are added as they come. A
  found merge request, and a definite "none", are kept per checkout and branch for the session;
  no token, no network or a timeout is asked again at the next opening. Nothing shows when
  nothing is found, and no error.
- The loads stop when the palette closes.
- The row reads `!<iid> <branch>` and `host/path`. Choosing it opens its URL with the system
  opener only when it is `https` on the forge's own host exactly (port included, no user part).
- Scoped to a task (`Tab`), "Open the merge request" shows only when one was recorded this
  session for its terminal, and runs `m` on its diff pane (opened first).

## Tokens

- One per host in the macOS Keychain: generic password, service `dev.sh1ft.gitlab`, account = the
  host as `origin` names it (a port included). Never written to a sh1ft file or a log; `Debug`
  on the store, the client and the token input never shows one.
- A personal access token with the `api` scope ("complete read and write access to the API";
  `read_api` cannot create a merge request):
  https://docs.gitlab.com/security/tokens/access_token_scopes/.
- Settings, GitLab lists the hosts (`TokenStore::hosts`, an attributes-only Keychain query, so no
  access prompt) with Remove. Adding goes through the command palette, "Add GitLab token": the
  host, then the token, typed or pasted, shown as dots, cleared once handed to the store.
- `glab` reuse reads its config file only (`~/Library/Application Support/glab-cli/config.yml`,
  then `~/.config/glab-cli/config.yml`), never runs `glab`. When `glab` keeps its token in the
  system keyring the file holds none and there is no offer. A host marked `is_oauth2` is
  skipped too: its token expires within hours and only `glab` can refresh it.

## GitLab API

- `GET /projects/:id` (`default_branch`): https://docs.gitlab.com/api/projects/.
- `GET /projects/:id/merge_requests?state=opened&source_branch=<b>` and
  `POST /projects/:id/merge_requests` (`source_branch`, `target_branch`, `title`,
  `description`): https://docs.gitlab.com/api/merge_requests/. `:id` is the URL-encoded path.
  The create call documents no `draft` attribute: `--draft` is the `Draft: ` title prefix
  (https://docs.gitlab.com/user/project/merge_requests/drafts/).
- `Authorization: Bearer` header, which takes personal access and OAuth tokens alike
  (`PRIVATE-TOKEN` refuses the OAuth token of a `glab` web login): HTTPS only with the
  system's certificate check, no redirect followed, 30 s per request, 1 MiB answers at most.

## Tests

`crates/sh1ft/tests/api.rs` (`mr_open_*`, among them two `pushurl` entries and a branch with a
`/`, which the stub percent-decodes as GitLab does): a clone whose `origin` fetches from
`https://gitlab.example.invalid/hotel-vaulnaire/demo.git` and pushes to
`ssh://git@gitlab.example.invalid/hotel-vaulnaire/demo.git`, a fake `ssh` (`core.sshCommand`,
`ssh.variant=simple`) serving the push from a bare folder beside it; a GitLab stub on 127.0.0.1
and a `MemoryStore`. No real instance, no real Keychain. `crates/sh1ft/tests/window.rs` drives
`m` on a dirty tree up to the commit request.
