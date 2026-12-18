# Motion and drag and drop: the window moves the way Dia's Splits do

Date: 2026-12-17 - Status: approved by the owner (2026-12-17)

Follows [the task view](2026-12-16-task-view-design.md) and
[the visual repositioning](2026-12-17-visual-repositioning-design.md). Reference: Dia 1.62 (released
2026-12-15), whose changelog says "Drag tabs, panes, and tasks together to create or expand a Split.
Reorder and minimize panes", and Dia 1.61, "Smoother transitions make it easier to follow content as
Peek expands into a tab or split view". No public page gives Dia's durations or curves: the feel is
tuned by eye on the real app.

## Intent

Today every change in the window happens at once: the sidebar appears and goes, a pane pops in, a
minimized pane vanishes and a chip appears elsewhere. The owner wants sh1ft to look finished and
complete, the way Dia's Splits feel: things move to where they go, so the eye follows them. And the
owner wants to rearrange a task with the mouse, as in Dia: drag a pane to another place in its split,
drag a task from the sidebar into the current split.

Success: every change of layout reads as a movement from where things were to where they are, the
owner reorders panes and pulls a task's pane into the current one by dragging, and nothing feels
slower to use than before.

## Goals

1. **Motion on every layout change** listed in [Motion](#motion): sidebar open and close, sections
   folding, switching tasks, adding, closing, minimizing, restoring and filling panes, the focus ring,
   the palette.
2. **Reorder panes by dragging** (gesture 1): a pane dragged by its bar onto another pane of the same
   task goes to the side of it the pointer shows, or swaps with it from its center.
3. **Pull a task into the current split by dragging** (gesture 2): a sidebar row dragged onto a pane
   of the selected task puts that task's pane on the side the pointer shows.
4. **A live preview while dragging**: the place the pane will take is drawn before the drop.
5. **Everything stays reachable by keyboard**: reordering gets keys (`move_pane_<dir>`); gesture 2
   already has one (`+ Add`, "From another task").

## Non-goals

- Gesture 3 (dragging one sidebar task onto another to merge them): later, owner's call
  (2026-12-17).
- Dropping a pane onto the shelf to minimize it, or onto a sidebar row to send it to another task.
- Rows sliding when a task changes section in the sidebar (Working to Needs you): later.
- Springs or physics: GPUI 0.2.2 has easing curves, not springs, and no extra crate is added.
- A setting to turn motion off: sh1ft follows macOS "Reduce motion".

## Anti-goals

- Waiting on an animation to type or to act: keys act at once, motion only draws.
- Terminals redrawing in a loop during a motion (one size change per motion and per pane, at most).
- Frames drawn while nothing moves: an idle window draws no animation frame.
- Motion for its own sake: no hover animation, nothing that moves on its own.
- A motion longer than 250 ms.

## Constraints

- GPUI 0.2.2 only (owner's approval to add an official GPUI package: none exists; `gpui-animation`,
  `gpui_transitions` and `gpui-ui-kit` are third-party and young, so none is added). GPUI gives
  `with_animation` (`repos/gpui/src/elements/animation.rs`, easings in its `easing` module),
  `Window::request_animation_frame`, and drag and drop on `div` (`on_drag`, `drag_over`, `can_drop`,
  `on_drop`; example `repos/gpui/examples/drag_drop.rs`).
- A terminal tells the core its size from one place, `TerminalView::set_grid`
  (`crates/sh1ft-term/src/view.rs`), called by the element from the bounds it gets
  (`crates/sh1ft-term/src/element.rs`). Every size change reaches the program as a resize.
- The panes are drawn at absolute rects computed from the tab's tree (`Layout::rects`,
  `panes::body`): a motion can draw rects between two layouts without touching the tree.
- The workspace model stays as it is: a tab is a binary tree of splits, one pane focused, one zoomed,
  a shelf (`tab.rs`, `layout.rs`, `workspace.rs`). `ui.json` keeps its format: no new state is saved.
- The sidebar width drag and the divider drag keep their live layout (spec of the sidebar top):
  they follow the pointer and are not animated.

## Approaches

Two choices, picked by the owner on 2026-12-17.

**Terminals during a motion.**
- A (picked): the pane's frame moves; the terminal does not follow every frame. It is laid out at
  its destination size from the first frame and clipped, or padded with the card's background, by the
  moving frame. The core gets one resize per pane per motion. The text stays anchored, as Dia keeps
  the web page anchored.
- B: the real width every frame. Simple, but about fifteen resizes per motion and per terminal,
  and Claude Code or nvim redrawing in a loop; the sidebar top spec already ruled it out.
- C: the sidebar slides over the content, then the layout jumps once at the end. Cheap, but the jump
  is the unfinished look this lot removes.

**What drives the motion.**
- A (picked): a small `motion` module in the app that interpolates rects (each pane's, the sidebar's,
  the focus ring's) from the layout before a change to the one after it, driven by animation frames.
  Moving, minimizing and adding need to know where a pane came from; only a model of rects knows it.
  GPUI's `with_animation` still draws the simple fades (palette, task switch, chevrons).
- B: `with_animation` alone. It animates one element in place and knows nothing of where a pane was:
  fades only, not the movement the owner wants.

Drag and drop has one sensible way: GPUI's own (`on_drag`, `drag_over`, `on_drop`). Tracking the
mouse by hand would redo what GPUI does.

## Motion

Durations and curves are the builder's starting values, tuned by eye on the real app within the
250 ms ceiling. "Moves" use ease-in-out; things entering use ease-out.

| Moment | What moves | Start value |
| --- | --- | --- |
| Sidebar open, close (button, key, collapse on release of a drag) | Its width between 0 and its width, the panes following; its rows keep their width and are clipped, never reflowed | 200 ms |
| A section folds or unfolds | Its rows' height, the chevron turning a quarter | 160 ms |
| Another task is selected | Nothing moves: the selected row shows its card and the task's panes show at once (owner's call after the real pass: the slide and the fade added nothing) | none |
| A pane is added (split, `+ Add`, a pending split placed, gesture drop) | The others move to their new rects; the new pane grows from the edge it splits and fades in | 220 ms |
| A pane closes | The others grow into the space; the closed one is not drawn | 180 ms |
| Minimize | The card shrinks and flies to the rect its shelf chip will take, fading; the chip shows as it lands; the others grow | 240 ms |
| Restore a chip | The reverse: from the chip's rect to its place in the split | 240 ms |
| Fill, and back | The focused pane grows to the task's area; the others fly to the shelf as in minimize; back is the reverse | 240 ms |
| Focus moves to another pane | The 1.5 px accent ring moves from one card to the other | 140 ms |
| Palette opens | Opacity 0 to 1, and 4 px down to its place (GPUI 0.2.2 cannot scale a `div`, only an `svg`); it closes at once | 120 ms |
| A drop (gestures 1 and 2) | The panes move from their rects to the new layout, the dropped one from the preview's rect | 220 ms |

Rules:
- **State changes at once.** A key or a click changes the workspace immediately, as today; the motion
  only draws the way there. Focus, typing and the next command never wait.
- **A motion interrupted starts from where things are drawn**, never from their old place: a second
  change during a motion begins at the current drawn rects.
- **Terminals** are laid out at the size of their destination rect from the first frame (approach A).
  A pane that leaves (closing, minimizing, folding into the shelf) keeps its last size and is clipped.
- **Reduce motion**: when macOS "Reduce motion" is on, every movement is replaced by a 120 ms fade at
  the destination, or nothing for the focus ring. Read live
  (`NSWorkspace.accessibilityDisplayShouldReduceMotion`, through `macos.rs`: GPUI has no API for
  it), so turning it on takes effect without a relaunch.
- **No frame when idle**: animation frames are asked only while a motion runs.

## Drag and drop

### Gesture 1: reorder the panes of a task

- **Source:** a pane's bar, anywhere but its buttons (the grip shows where; on a narrow bar where the
  grip is dropped, the title still drags). A press and release without moving still focuses the pane.
- **Not offered** when the task has one pane in the tree, or is filled (zoomed).
- **While dragging:** the dragged card dims to 40 %; a small ghost of its bar (icon, title) follows
  the pointer; over another pane of the same task, the preview shows.
- **Zones on the target pane:** its inner third (centered) means swap; elsewhere, the side nearest the
  pointer (the card cut by its diagonals) means "put it on that side". The preview is the rect the
  dragged pane would take: the target's whole card for a swap, its half on that side otherwise, filled
  with the accent at 15 % and ringed with the accent at 1.5 px. It moves between zones with the same
  ease (100 ms).
- **On drop:** a swap exchanges the two leaves in the tree (ratios stay); a side drop takes the
  dragged leaf out and splits the target on that side, half and half. The dragged pane takes the
  focus. Then the drop motion plays.
- **Dropped elsewhere** (over itself, the top bar, the sidebar, outside the window): nothing changes,
  the dimmed card comes back.
- **Keys:** `move_pane_left`, `move_pane_down`, `move_pane_up`, `move_pane_right` swap the focused
  pane with its neighbor in that direction (`Layout::neighbor`), with the drop motion. Default keys
  are the builder's call, checked against the existing keymap and the prefix mode.

### Gesture 2: pull a task's pane into the current split

- **Source:** a sidebar task row other than the selected one. A click still selects it; dragging does
  not change the selection.
- **Target:** any pane of the selected task, with the four side zones only (no swap). The ghost is the
  row's title and agent icon.
- **What moves:** what the palette's "From another task" moves today (`Workspace::move_leaf`): the
  dragged task's focused pane, and its diff pane when the diff sits in the same task. It goes on the
  side the pointer shows, beside the target pane (today `move_leaf` always goes right of the focused
  pane: it gains a target and a side). A task left empty goes and its number is free again, as today.
- **The selected task filled (zoomed):** its one visible pane is the target. The drop ends the fill,
  as the palette's "From another task" does today (`move_leaf` sets `zoomed` false): the folded panes
  come back from the shelf as in "Fill, and back" while the dropped pane takes its place, one motion.
  (Builder's call, open to the owner.)
- **Dropped elsewhere:** nothing changes.

## Left to the builder

- The shape of the `motion` module and where it hooks into `WorkspaceWindow` (render, the workspace
  changes, the sidebar toggle), as long as the rules above hold.
- How the terminal is laid out at its destination size while its frame moves (an inner element sized
  to the destination inside a clipping card is the expected way; a hold on `set_grid` is the other).
- The exact curves and durations within the 250 ms ceiling, tuned on the real app.
- The default keys of `move_pane_<dir>`.
- How the ghost is drawn, within the visual repositioning's chrome roles.

## Verification

- Unit tests: rect interpolation (start, middle, end, zero duration for Reduce motion), an
  interrupted motion starting from the drawn rects, the drop zone of a point on a card (each side and
  the center), `Layout` swap and side insert, `move_leaf` with a target and a side, the move keys.
- A terminal gets exactly one resize per motion (counted on `TermInput::Resize`, as
  `view_tests.rs` counts them).
- An idle window asks for no animation frame (counted).
- A real pass on the bundle with invented demo repos: every moment of the motion table, both
  gestures and their keys, Reduce motion on and off, a narrow window (623 px), light and dark;
  screenshots of a drag preview, and a frame-by-frame capture of one minimize.
- Frame times during a motion with four terminal panes, against the idle baseline.

## Documentation

- `docs/integrations/gpui.md`: the motion module, the terminal sizing during a motion, GPUI drag and
  drop as used here.
- `docs/integrations/config.md`: the `move_pane_<dir>` actions and their keys.
