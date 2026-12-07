# herdr-core lifecycle and isolation

Checked against herdr-core v0.1.23: `src/paths.rs`, `src/platform/macos_launchd.rs`, `src/help.txt`.

## Binary

`cargo install --git https://github.com/herdrdev/herdr-core --tag v0.1.23 --locked herdr-core`
builds one executable, `herdr-core`, which answers as `hc 0.1.23`. Cargo fetches the
`vendor/ghostty` submodule itself; the build needs Zig 0.16 ([toolchain](../../build/toolchain.md)).
Release build: 6.8 MB.

## Where a core lives

`Paths::from_env` resolves, per session:

| What | Source, first match wins |
| --- | --- |
| Session name | `HC_SESSION` (isolates a core) |
| State | `$XDG_STATE_HOME/herdr-core/<session>`, else the platform default |
| Config | `$XDG_CONFIG_HOME/herdr-core/config.toml` (**shared by all sessions**) |
| Socket | `HC_SOCKET`, else `socket` in config, else `$XDG_RUNTIME_DIR/herdr-core/<session>.sock`, else `<state>/<session>.sock` (macOS has no `XDG_RUNTIME_DIR` by default) |
| Holder socket | beside the socket, extension replaced: `c.sock` gives `c.holder.sock`; holders on `c.holder.<id>.sock` |

The socket path, holder suffix included, must fit the platform limit (`sun_path` minus one: 103 bytes on macOS), or the
core refuses to start with a "socket path too long" error.

**For sh1ft:** set all four (`HC_SESSION`, `HC_SOCKET`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME`) to
sh1ft-owned locations, so the bundled core never meets a user's own Herdr install or its settings.

## Starting and stopping

- `hc server start|stop|status|restart`. `stop` parks kept terminals; the next `start` resumes them.
- On macOS, a core started by an app runs as a **one-shot launchd job**, so it gets its own
  coalition: with `setsid` alone, macOS can kill it when the app quits (module comment in
  `macos_launchd.rs`). In spike 01, after `server stop`, `launchctl list` showed nothing left.
- A separate **holder** process (`holder.rs`, `holder.sock`) holds the PTYs; that it keeps them
  across a core restart is read from the source, not exercised yet.
- `hc update` replaces the binary from upstream releases (`HERDR_RELEASES_URL`). The bundled core
  must never do that ([decision 0003](../../architecture/decisions/0003-single-dmg-distribution.md)).

## Not checked yet

- The platform default state directory on macOS when `XDG_STATE_HOME` is unset (`platform::data_dirs`).
- What the launchd job does when the binary lives inside a signed, notarized app bundle.
- Behavior across logout (`keeps_running_after_logout` is `null` in `server.status`).
