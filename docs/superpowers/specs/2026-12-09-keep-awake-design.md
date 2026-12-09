# Keep Awake

## Why

A long agent run must not be cut by the Mac going to sleep. sh1ft holds sleep off itself, the way
`caffeinate` does, with three modes chosen from the sidebar.

## Approaches

1. **macOS power assertions through IOKit, called by sh1ft** (chosen). The same call `caffeinate`
   makes. No child process; macOS releases the assertion when sh1ft quits or crashes. Links the
   IOKit system framework, no new crate.
2. A `/usr/bin/caffeinate -w <pid>` child process. Simple, but a process to manage, started and
   killed at every Auto toggle, and a failed start goes unnoticed.

## Design

- Modes:
  - **Off**: no assertion.
  - **Auto**: the Mac stays awake (idle system sleep held off) while at least one pane reports
    `working`. The display may sleep.
  - **On**: the Mac and the display stay awake, always.
- The wanted hold derives from the mode and the panes' states. It is recomputed after every
  window change; an assertion is created or released only when the result changes. Assertions
  are named "sh1ft".
- A button in the sidebar footer, right of "New Tab": a cup icon (Lucide `coffee`). Muted when
  Off, normal when Auto, accent when On; in Auto a dot shows when the hold is active. A click
  cycles Off, Auto, On; a tooltip names the mode.
- An action `keep_awake` cycles the mode, in the palette as "Keep Awake: Cycle Mode". No default
  shortcut.
- The mode is saved in `ui.json`, Off by default; an older file loads.

## Non-goals

- Sleep with the lid closed: macOS enforces it on battery, as with `caffeinate`.
- Holding sleep off while sh1ft is closed.

## Left to the builder

- The IOKit binding lives in `macos.rs`, with a no-op outside macOS.
- The rule from mode and states to hold is a pure, tested function.
