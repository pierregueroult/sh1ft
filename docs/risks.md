# Technical risks

The risks listed in the project brief, with what is known so far. Updated after each spike.

| Risk | Status | Notes |
| --- | --- | --- |
| herdr-core and libghostty compatibility | **Mitigated** | Separate processes, protocol spoken by the client ([0002](architecture/decisions/0002-client-speaks-the-core-protocol.md)). Core and client use different ghostty commits |
| Ownership of PTYs | **Resolved** | herdr-core owns them through its holder process; survival across a core restart not exercised yet |
| Access to raw terminal streams | **Resolved** | `terminal.attach` gives raw bytes per channel, with flow control |
| Terminal state after reconnection | **Resolved** | The core repaints on attach ([spike 01](spikes/01-headless-attach.md)) |
| Accurate TUI rendering | **Mostly resolved** | Colors, styles, alternate screen, wide characters, kitty keyboard, mouse reporting and bracketed paste work ([spike 02](spikes/02-gpui-terminal.md), [gpui](integrations/gpui.md)). IME and grapheme clusters (mode 2027) not done. libghostty's OSC parser buffers an OSC 52 payload without bound before sh1ft sees it (upstream) |
| GPUI and libghostty API stability | Open | Both pre-1.0. GPUI standalone repo not published yet ([gpui](integrations/gpui.md)). Build needs the Metal toolchain or `runtime_shaders` |
| Agent lifecycle detection | **Partly resolved** | Claude Code reports OSC 7501 natively and `events.subscribe` streams it ([agents](integrations/agents.md)). Codex and Mistral Vibe report it natively from known releases, not run here; the settings page tells which installed versions do |
| Semantic context from terminal output | Open | `terminal.read` gives text; native agent history adapters may still be needed |
| Secret filtering | Open | Nothing done |
| Prompt injection through terminal output | Open | Terminal output must be treated as untrusted data by the context engine |
| Agents acting through the local API | **Accepted** | An agent is a shell of the owner, so sh1ft's checks only hold against mistakes, not against a hostile agent: repo-local git filter drivers run on sh1ft's diff reads, a parent folder swapped for a symlink can race an untracked read, the git config can change between `mr.open`'s checks and its push, and any pane process can push its task branch to a project whose host has a stored token (the answer and the notice name the project). Revisit when agents are sandboxed ([forge](integrations/forge.md), [lifecycle](integrations/herdr-core/lifecycle.md)) |
| Shell environment of new terminals | **Accepted** | A login shell runs the user's profile, which may start other tools. Shells say `TERM_PROGRAM=ghostty`, so a profile that starts tmux in Ghostty starts it in sh1ft too; such a profile tests `SH1FT_TERMINAL` ([lifecycle](integrations/herdr-core/lifecycle.md#sh1fts-core)) |
| Single .dmg distribution | **Partly resolved** | `cargo xtask dmg` ships the client and its core as a helper app; signing and notarization not done, and the core still shares herdr-core's config folder ([0003](architecture/decisions/0003-single-dmg-distribution.md)) |
