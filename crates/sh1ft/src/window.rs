//! The main window: the native tab list on the left, the selected terminal in the center.

mod browser_commands;
pub(crate) mod browsers;
mod children;
mod forge;
mod launcher;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use futures::future::{self, Either};
use gpui::{
    AnyView, App, Bounds, Context, Div, Entity, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseMoveEvent, Pixels, Point, Render, Size, Subscription, Window, actions, div, point,
    prelude::*, px, size,
};
use sh1ft_api::{ApiError, DiffShowResult, ErrorCode};
use sh1ft_hc::HcError;
use sh1ft_hc::{AttachRequest, Client, RunRequest, Stream, StreamEvent, SubscribeFilter};
use sh1ft_term::{TermInput, TermIo, TerminalEvent, TerminalView, ViewOptions};

use crate::api::handlers::{ApiHandler, ApiServer, MR_DEADLINE, UiRequest};
use crate::api::server::ServerHandle;
use crate::api::shell_env::ShellEnv;
use crate::api::tokens::{ApiTokens, Issued};
use crate::appearance::ConfigState;
use crate::browser::browser_target;
use crate::browser::view::BrowserView;
use crate::core::{
    CorePaths, STOP_TIMEOUT, ensure_core, mark_clean_quit, run_dir, stop_everything,
};
use crate::diff::view::DiffView;
use crate::diff::{self, diff_leaf, diff_target};
use crate::keymap::{Command, KeymapView, Prefix, PrefixOutcome};
use crate::layout::{Dir, Direction, Layout, Rect};
use crate::motion::Arm;
use crate::palette::{self, Entry, Palette as PaletteState, Shown};
use crate::panes::{self, DividerDrag};
use crate::recipe::{Launch, Recipe, launch_argv};
use crate::sidebar;
use crate::theme;
use crate::workspace::{self, Effect, LABEL, Saved, SidebarPrefs, ViewState, Workspace};

/// Lines of scrollback kept by a view, and asked back from the core on attach.
const SCROLLBACK: usize = 10_000;

/// What the header says while the core is away.
pub const RECONNECTING: &str = "Reconnecting to the terminal core…";

/// The wait before each attempt to start the core again: doubling from the first, capped.
const RETRY_FIRST: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);

/// The wait before attempt `n` (from 0): 0.5 s, 1 s, 2 s, 4 s, then 5 s.
pub fn retry_delay(n: u32) -> Duration {
    RETRY_FIRST
        .checked_mul(1u32.checked_shl(n).unwrap_or(u32::MAX))
        .map_or(RETRY_MAX, |d| d.min(RETRY_MAX))
}

pub use crate::appearance::ReloadConfig;

actions!(
    sh1ft,
    [
        NewTab,
        ClosePane,
        CloseTab,
        SplitRight,
        SplitDown,
        FocusLeft,
        FocusDown,
        FocusUp,
        FocusRight,
        ResizeLeft,
        ResizeDown,
        ResizeUp,
        ResizeRight,
        MovePaneLeft,
        MovePaneDown,
        MovePaneUp,
        MovePaneRight,
        Zoom,
        NextTab,
        PrevTab,
        OpenSettings,
        Palette,
        Search,
        CopyMode,
        OpenConfig,
        OpenKeymap,
        Quit,
        NextWaiting,
        KeepAwake,
        ShowDiff,
        AddPane,
        MinimizePane,
        ToggleSidebar,
        ToggleControl,
    ]
);

/// Selects the tab at that index, from 0.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = sh1ft, no_json)]
pub struct GotoTab(pub usize);

/// Brings back the selected task's shelf chip at that index, from 0.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = sh1ft, no_json)]
pub struct RestorePane(pub usize);

/// Writes text to the focused pane's program, as if typed.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = sh1ft, no_json)]
pub struct SendText(pub String);

/// The default mode's keys, without a config (tests and before the config loads).
pub fn bind_keys(cx: &mut App) {
    crate::keymap::install(cx, &sh1ft_config::Config::default());
}

/// What new terminals start with, and where the tab order is kept.
#[derive(Debug, Clone)]
pub struct WindowSettings {
    /// The user's login shell, started as `<shell> -l`.
    pub shell: String,
    pub home: PathBuf,
    /// `ui.json`; None keeps nothing.
    pub ui_path: Option<PathBuf>,
    /// Open a shell when the core's first snapshot holds no terminal (the app's first launch).
    pub first_shell: bool,
    /// How to start the core again when it goes away; None leaves the window disconnected.
    pub core: Option<CoreLaunch>,
}

/// What `ensure_core` needs to start the core.
#[derive(Debug, Clone)]
pub struct CoreLaunch {
    pub bin: PathBuf,
    pub paths: CorePaths,
    pub env: HashMap<String, String>,
}

/// The state a change starts from: [`WorkspaceWindow::after_change`] saves and animates what
/// differs.
struct Before {
    saved: Saved,
    shown: Option<(u64, Layout, bool)>,
}

pub struct WorkspaceWindow {
    client: Client,
    workspace: Workspace,
    settings: WindowSettings,
    views: HashMap<String, Entity<TerminalView>>,
    /// Terminals this window asked for: each selected as soon as its tab appears.
    pending: HashSet<String>,
    /// The last new tab whose reply was adopted. Replies, and the order the core creates the
    /// terminals in, can differ from the order they were asked in: a reply never takes the
    /// selection from an adopted tab further right.
    adopted: Option<String>,
    /// The pane the keyboard focus was last given to: focus moves only when this changes.
    last_focused: Option<String>,
    /// Counts the connections to the core: work started on an older one is dropped.
    generation: u64,
    /// Starting the core again after it went away, while it runs.
    reconnecting: Option<gpui::Task<()>>,
    focus: FocusHandle,
    /// Each view's `Closed` watch, dropped with the view.
    watches: HashMap<String, Subscription>,
    /// The core's first snapshot was handled (it decides on the first shell).
    snapshot_seen: bool,
    /// The prefix has waited long enough for its keys to show; the timer that says so.
    hints_shown: bool,
    hints_timer: Option<gpui::Task<()>>,
    /// The number the Dock badge shows: the agents waiting.
    badge: usize,
    /// What sleep Keep Awake holds off now.
    held: crate::awake::Hold,
    #[cfg(target_os = "macos")]
    sleep: crate::macos::SleepHold,
    /// Redraws the agents' ages now and then, while the agents view shows.
    clock: Option<gpui::Task<()>>,
    /// The center's size at the last render: where the selected tab's panes are laid out.
    center: Size<Pixels>,
    dragging: Option<DividerDrag>,
    /// The sidebar's edge while held.
    sidebar_drag: Option<SidebarDrag>,
    /// Where the selected task's cards are drawn while they move to their layout.
    motion: panes::PaneMotion,
    /// When the frame being drawn started: what every motion of that frame is read at.
    frame_time: Instant,
    /// The sidebar's drawn width, which slides to [`WorkspaceWindow::sidebar_width`].
    slide: sidebar::Slide,
    /// Each section toggled lately: whether it opened, and when.
    folds: HashMap<String, (bool, Instant)>,
    /// The sidebar rows' bounds at the last paint.
    row_bounds: sidebar::RowBounds,
    /// Bumped each time the palette opens: it eases in afresh.
    palette_opened: u64,
    palette_was: bool,
    /// While a pane is dragged: the pane and the zone it would drop in, and the pane dragged.
    drop: Option<(String, panes::Zone)>,
    drag_source: Option<String>,
    /// The window's width at the last layout, which the sidebar's drawn width depends on.
    viewport: f32,
    /// The prefix machine; None in the default keyboard mode.
    prefix: Option<Prefix>,
    /// The keys the chrome shows, in the keyboard mode in force.
    keymap: KeymapView,
    /// A paste held for the user's answer, and the terminal it goes to.
    confirm: Option<(Entity<TerminalView>, String)>,
    /// The command palette or the config problems, while open.
    palette: Option<Shown>,
    /// The launcher's branches and merge requests being loaded: dropped when it closes.
    palette_loads: Vec<gpui::Task<()>>,
    /// A quit held for the user's answer: the agents still working and the unsent review
    /// comments when it was asked.
    quit_confirm: Option<(usize, usize)>,
    /// The terminals and the core are being stopped: the app quits next.
    quitting: bool,
    /// The diff panes, by the terminal each follows.
    diffs: HashMap<String, Entity<DiffView>>,
    /// Comments held for the user's answer while their agent works: its terminal.
    send_confirm: Option<String>,
    /// A close held for the user's answer (a diff pane's unsent comments, a child that works
    /// or waits): what it closes and the question.
    close_confirm: Option<(HeldClose, String)>,
    /// A merge request's refusal asking the owner (copy `glab`'s token, ask for a commit).
    mr_offer: Option<diff::mr::Offer>,
    /// The notice over the panes: a merge request's URL, or something said once.
    banner: Option<diff::mr::Banner>,
    /// Each task's browser, by task key.
    browsers: HashMap<String, browsers::BrowserSlot>,
    /// Each task's record (console, requests, bug counts, reference counters), by task key:
    /// made by its first browser start, handed to each of its browsers, gone with the task.
    records: HashMap<String, Arc<sh1ft_browser::TaskRecord>>,
    /// The browser panes in a tab, by task key, and their events.
    browser_views: HashMap<String, (Entity<BrowserView>, gpui::Subscription)>,
    /// The tasks whose browser pane is shown.
    browsers_shown: HashSet<String>,
    /// Whether any of the app's windows can be seen: hidden, minimized or covered, the app
    /// shows no browser pane.
    app_seen: bool,
    /// Tells `app_seen` of its changes, while the window lives.
    #[cfg(target_os = "macos")]
    _app_seen_watch: Option<crate::macos::OcclusionWatch>,
    /// The browser chip under the mouse: `cmd-w` closes its browser.
    hovered_chip: Option<String>,
    /// This window, for the work that ends outside of its updates.
    handle: gpui::AnyWindowHandle,
    /// The browsers' starts and ends under way, and the launch's sweep of their folders.
    browser_work: browsers::BrowserWork,
}

/// What a close held for the user's answer closes once confirmed.
enum HeldClose {
    /// The diff pane following this terminal.
    Diff(String),
    /// Every leaf of a tab, terminals and diff panes.
    Tab(Vec<String>),
    /// A child terminal the owner stops for good.
    Child(String),
    /// The browser of the task with this key, ended with its pane.
    Browser(String),
}

impl HeldClose {
    /// Whether the held close is about the diff pane following `terminal` alone.
    fn is_diff_of(&self, terminal: &str) -> bool {
        matches!(self, HeldClose::Diff(held) if held == terminal)
    }

    /// The dialog's accepting button: what the close does.
    fn accept_label(&self) -> &'static str {
        match self {
            HeldClose::Child(_) => "Stop  ⏎",
            HeldClose::Browser(_) => "Close  ⏎",
            HeldClose::Diff(_) | HeldClose::Tab(_) => "Discard  ⏎",
        }
    }
}

/// How long the prefix waits before it shows its keys: a quick hand never sees them.
const HINTS_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// How often the agents' ages are redrawn: they show minutes.
const AGE_TICK: std::time::Duration = std::time::Duration::from_secs(20);

/// A pane never gets smaller than this many columns and rows.
const MIN_COLS: f32 = 10.;
const MIN_ROWS: f32 = 3.;

/// The smallest layout rect, in pixels: `MIN_COLS` by `MIN_ROWS` cells, the padding, the pane's
/// bar, and the gap the card gives up around it (`panes::card`).
fn min_pane(window: &Window, cx: &App) -> (f32, f32) {
    let (cell_w, line_h) = sh1ft_term::cell_size(window, cx);
    let padding = cx
        .try_global::<sh1ft_term::Appearance>()
        .map_or((0., 0.), |a| a.padding);
    (
        MIN_COLS * f32::from(cell_w) + 2. * padding.0 + theme::GAP,
        MIN_ROWS * f32::from(line_h) + 2. * padding.1 + theme::PANE_BAR + theme::GAP,
    )
}

/// A drag on the sidebar's edge, while the button is held.
#[derive(Debug, Clone, Copy)]
struct SidebarDrag {
    /// What letting go does: the live width, or hide.
    to: sidebar::Drag,
    /// Where the pointer is, for the width chip.
    pointer: Point<Pixels>,
    /// How far right of the edge the press landed, so a press alone moves nothing.
    grab: f32,
    /// The width drawn when the press landed: letting go there keeps the saved width, which a
    /// narrow window draws smaller.
    from: f32,
}

impl SidebarDrag {
    /// The width the sidebar draws at while held: never under the minimum.
    fn width(self) -> f32 {
        match self.to {
            sidebar::Drag::Width(width) => width,
            sidebar::Drag::Hide => theme::SIDEBAR_MIN,
        }
    }
}

/// `sidebar` shown, for the width it slides shut from.
fn opened(sidebar: &SidebarPrefs) -> SidebarPrefs {
    let mut open = sidebar.clone();
    open.collapsed = false;
    open
}

/// The sidebar's width on screen in a window `viewport` wide: its saved width, narrowed to
/// leave the terminals room, 0 when collapsed.
fn shown_width(sidebar: &SidebarPrefs, viewport: f32) -> f32 {
    if sidebar.collapsed {
        0.
    } else {
        sidebar::fit_width(sidebar.width(), viewport)
    }
}

fn viewport_width(window: &Window) -> f32 {
    f32::from(window.viewport_size().width)
}

/// Where the terminals' area starts in the window: right of the sidebar (the main area's padding
/// when it is collapsed), under the main area's padding, the top bar and a gap.
fn center_origin_for(sidebar_width: f32) -> (f32, f32) {
    // Never under the padding: a sidebar sliding shut hands over to it without a jump.
    let x = sidebar_width.max(theme::MAIN_PAD);
    (x, theme::MAIN_PAD + theme::TOP_BAR + theme::GAP)
}

/// The window minus the sidebar, inset by the main area's padding on its other sides (the left
/// one too when the sidebar is collapsed), under the top bar and a gap: where the panes lie.
fn center_of(window: &Window, sidebar_width: f32) -> Size<Pixels> {
    let mut center = window.viewport_size();
    center.width -= px(center_origin_for(sidebar_width).0 + theme::MAIN_PAD);
    center.height -= px(2. * theme::MAIN_PAD + theme::TOP_BAR + theme::GAP);
    center
}

impl WorkspaceWindow {
    pub fn new(
        client: Client,
        workspace: Workspace,
        settings: WindowSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> WorkspaceWindow {
        subscribe(&client, 0, window, cx);
        // Read already at launch; kept in step with the workspace that saves it.
        crate::appearance::set_mode(cx, workspace.appearance);
        // A reload can switch the keyboard mode, the prefix or the mouse options.
        cx.observe_global::<ConfigState>(|w, cx| {
            let config = cx.global::<ConfigState>().config.clone();
            w.set_keymap(&config);
            let options = view_options(cx);
            for view in w.views.values() {
                view.update(cx, |view, _| view.set_options(options));
            }
            cx.notify();
        })
        .detach();
        // GPUI runs a bound key's action before any key listener: while the palette or a
        // question is open, or the prefix waits on a diff pane (whose keys are bound), this
        // stops every key before the keymap. The window's capture listener, the first on
        // the path, still gets the key and hands it to the palette.
        let this = cx.entity().downgrade();
        let handle = window.window_handle();
        cx.intercept_keystrokes(move |_, window, cx| {
            let open = window.window_handle() == handle
                && this.upgrade().is_some_and(|w| w.read(cx).holds_keys());
            if open {
                cx.stop_propagation();
            }
        })
        .detach();
        // An agent that ends on the focused pane while the window is in the background was not
        // seen: it waits for the window to come back.
        cx.observe_window_activation(window, |w, window, cx| {
            w.workspace.set_away(!window.is_window_active());
            w.workspace.mark_seen();
            cx.notify();
        })
        .detach();
        // Closing the window quits sh1ft: the quit decides, and stops the terminals first.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |w, cx| {
                w.request_quit(cx);
                false
            })
            .unwrap_or(true)
        });
        #[cfg(target_os = "macos")]
        crate::macos::ask_to_notify();
        let focus = cx.focus_handle();
        focus.focus(window);
        let viewport = viewport_width(window);
        let width = shown_width(&workspace.sidebar, viewport);
        let center = center_of(window, width);
        let run = settings.core.as_ref().map(|core| run_dir(&core.paths));
        let browser_work = browsers::BrowserWork::at_launch(&workspace, run, cx);
        #[cfg(target_os = "macos")]
        let app_seen_watch = watch_app_seen(cx);
        WorkspaceWindow {
            client,
            workspace,
            settings,
            views: HashMap::new(),
            pending: HashSet::new(),
            adopted: None,
            last_focused: None,
            generation: 0,
            reconnecting: None,
            focus,
            watches: HashMap::new(),
            snapshot_seen: false,
            hints_shown: false,
            hints_timer: None,
            badge: 0,
            held: crate::awake::Hold::default(),
            #[cfg(target_os = "macos")]
            sleep: crate::macos::SleepHold::default(),
            clock: None,
            center,
            viewport,
            dragging: None,
            sidebar_drag: None,
            motion: panes::PaneMotion::default(),
            frame_time: Instant::now(),
            slide: sidebar::Slide::new(width),
            folds: HashMap::new(),
            row_bounds: sidebar::RowBounds::default(),
            palette_opened: 0,
            palette_was: false,
            drop: None,
            drag_source: None,
            confirm: None,
            palette: None,
            palette_loads: Vec::new(),
            quit_confirm: None,
            quitting: false,
            diffs: HashMap::new(),
            send_confirm: None,
            close_confirm: None,
            mr_offer: None,
            banner: None,
            browsers: HashMap::new(),
            records: HashMap::new(),
            browser_views: HashMap::new(),
            browsers_shown: HashSet::new(),
            app_seen: true,
            #[cfg(target_os = "macos")]
            _app_seen_watch: app_seen_watch,
            hovered_chip: None,
            handle: window.window_handle(),
            browser_work,
            prefix: cx
                .try_global::<ConfigState>()
                .and_then(|state| Prefix::for_config(&state.config)),
            keymap: cx.try_global::<ConfigState>().map_or_else(
                || KeymapView::from_config(&sh1ft_config::Config::default()),
                |state| KeymapView::from_config(&state.config),
            ),
        }
    }

    /// Tells macOS an agent waits for the user: a notification while the window is away.
    fn announce(&self, address: &str) {
        let Some(pane) = self.workspace.pane(address) else {
            return;
        };
        let Some(status) = pane.status.as_ref() else {
            return;
        };
        let title = Some(status.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| workspace::display_title(pane, None));
        let folder = pane
            .project
            .as_ref()
            .map(|p| crate::sections::folder_label(Some(&p.checkout), Some(&self.settings.home)));
        let body = match folder {
            Some(folder) => format!("{} · {folder}", crate::sections::state_label(status)),
            None => crate::sections::state_label(status),
        };
        #[cfg(target_os = "macos")]
        crate::macos::notify(address, &title, &body);
        #[cfg(not(target_os = "macos"))]
        let _ = (title, body);
    }

    /// Keep Awake follows its mode and the agents at work.
    fn update_awake(&mut self) {
        let hold = crate::awake::hold(self.workspace.awake, crate::awake::working(&self.workspace));
        if hold != self.held {
            self.held = hold;
            #[cfg(target_os = "macos")]
            self.sleep.set(hold);
        }
    }

    /// The next Keep Awake mode: Off, Auto, On.
    pub(crate) fn cycle_awake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_with(window, cx, |ws| ws.awake = ws.awake.next());
    }

    /// The Dock badge follows the number of agents waiting.
    fn update_badge(&mut self) {
        let waiting = crate::sections::agent_sections(&self.workspace)
            .into_iter()
            .find(|(s, _)| *s == crate::sections::Section::Attention)
            .map_or(0, |(_, panes)| panes.len());
        if waiting != self.badge {
            self.badge = waiting;
            #[cfg(target_os = "macos")]
            crate::macos::set_badge(waiting);
        }
    }

    /// Runs the clock only while the window is active.
    fn update_clock(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.clock = None;
            return;
        }
        if self.clock.is_none() {
            self.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AGE_TICK).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    /// What the header says while the core is away.
    /// The header's one-line notice: the core reconnecting, else the config's problems.
    pub fn notice(&self, cx: &App) -> Option<gpui::SharedString> {
        if self.reconnecting.is_some() {
            return Some(RECONNECTING.into());
        }
        match cx
            .try_global::<ConfigState>()
            .map_or(0, |s| s.problems.len())
        {
            0 => None,
            1 => Some("1 config problem".into()),
            n => Some(format!("{n} config problems").into()),
        }
    }

    /// Opens the list of the config's problems.
    pub(crate) fn show_problems(&mut self, cx: &mut Context<Self>) {
        let list = cx
            .try_global::<ConfigState>()
            .map(|s| s.problems.clone())
            .unwrap_or_default();
        self.palette = Some(Shown::Problems(list));
        cx.notify();
    }

    /// The core went away: starts it again in the background, retrying with a growing wait,
    /// then picks the workspace back up on the new connection.
    fn core_lost(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        if generation != self.generation || self.reconnecting.is_some() || self.quitting {
            return;
        }
        let Some(launch) = self.settings.core.clone() else {
            return;
        };
        self.reconnecting = Some(cx.spawn_in(window, async move |this, cx| {
            let mut attempt = 0;
            let client = loop {
                cx.background_executor().timer(retry_delay(attempt)).await;
                attempt = attempt.saturating_add(1);
                let launch = launch.clone();
                let started = cx
                    .background_spawn(async move {
                        ensure_core(&launch.bin, &launch.paths, &launch.env).await
                    })
                    .await;
                if let Ok(client) = started {
                    break client;
                }
                if this.upgrade().is_none() {
                    return;
                }
            };
            let _ = this.update_in(cx, |w, window, cx| w.reconnected(client, window, cx));
        }));
        cx.notify();
    }

    /// Drops every view of the old connection and subscribes again: the new snapshot keeps the
    /// terminals the core still has, and the selected tab's panes attach again.
    fn reconnected(&mut self, client: Client, window: &mut Window, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        // Maybe a new core, counting its addresses from `t1` again.
        self.workspace.forget_removed();
        self.client = client;
        self.reconnecting = None;
        self.views.clear();
        self.watches.clear();
        self.confirm = None;
        self.last_focused = None;
        let addresses: Vec<String> = self
            .workspace
            .panes
            .iter()
            .map(|p| p.address.clone())
            .collect();
        for address in &addresses {
            self.workspace.set_view(address, ViewState::None);
        }
        subscribe(&self.client, self.generation, window, cx);
        self.focus.focus(window);
        cx.notify();
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// Takes the keyboard mode from `config`: the prefix machine or none.
    pub fn set_keymap(&mut self, config: &sh1ft_config::Config) {
        self.prefix = Prefix::for_config(config);
        self.keymap = KeymapView::from_config(config);
    }

    /// Keep Awake's mode, and whether it holds sleep off now.
    pub(crate) fn awake(&self) -> (crate::awake::Mode, bool) {
        (self.workspace.awake, self.held.any())
    }

    /// The keys the chrome shows, in the keyboard mode in force.
    pub(crate) fn keymap(&self) -> &KeymapView {
        &self.keymap
    }

    pub fn prefix_pending(&self) -> bool {
        self.prefix.as_ref().is_some_and(Prefix::is_pending)
    }

    /// The chip the focused pane shows while the prefix waits for its key.
    /// A paste waits for the user's answer.
    pub fn paste_pending(&self) -> bool {
        self.confirm.is_some()
    }

    /// Sends or drops the held paste, then gives the focus back to its terminal.
    fn answer_paste(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((view, text)) = self.confirm.take() else {
            return;
        };
        // Only into the terminal it was meant for, still the one in front.
        if accept && self.selected_view() == Some(&view) {
            view.update(cx, |view, cx| view.paste_confirmed(&text, cx));
        }
        match self.selected_view() {
            Some(view) => view.read(cx).focus_handle().focus(window),
            None => self.focus.focus(window),
        }
        cx.notify();
    }

    /// While a paste waits, enter sends it, escape drops it and other keys do nothing.
    fn confirm_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_paste(true, window, cx),
            "escape" => self.answer_paste(false, window, cx),
            _ => {}
        }
    }

    /// Panes whose agent works or waits on the user: quitting would stop them. A finished
    /// child's last status is stale.
    pub fn busy_agents(&self) -> usize {
        self.workspace
            .panes
            .iter()
            .filter(|p| {
                !p.finished
                    && p.status
                        .as_ref()
                        .is_some_and(|s| matches!(s.state.as_str(), "working" | "blocked"))
            })
            .count()
    }

    /// Review comments not yet sent, over every diff pane: quitting would drop them.
    pub fn unsent_comments(&self, cx: &App) -> usize {
        self.diffs
            .values()
            .map(|view| view.read(cx).comments().len())
            .sum()
    }

    /// The terminals and the core are being stopped: nothing new starts.
    pub fn quitting(&self) -> bool {
        self.quitting
    }

    /// A quit waits for the user's answer.
    pub fn quit_pending(&self) -> bool {
        self.quit_confirm.is_some()
    }

    /// Keys skip the keymap and go to the window's own listener: a question or the palette is
    /// open, or the prefix waits while a diff pane (whose keys are bound) has the focus.
    pub fn holds_keys(&self) -> bool {
        self.palette.is_some()
            || self.confirm.is_some()
            || self.quit_confirm.is_some()
            || self.send_confirm.is_some()
            || self.close_confirm.is_some()
            || self.mr_offer.is_some()
            || (self.prefix_pending() && self.focused_diff().is_some())
    }

    /// A close (a diff pane with unsent comments, a working child) waits for the user's answer.
    pub fn close_pending(&self) -> bool {
        self.close_confirm.is_some()
    }

    /// The diff pane following `terminal`, if one is open.
    pub fn diff_view(&self, terminal: &str) -> Option<&Entity<DiffView>> {
        self.diffs.get(terminal)
    }

    /// The diff pane holding the focus.
    pub fn focused_diff(&self) -> Option<&Entity<DiffView>> {
        let terminal = diff_target(self.workspace.focused_leaf()?)?;
        self.diffs.get(terminal)
    }

    /// What a layout leaf shows: a terminal's view, a diff pane or a browser pane.
    pub(crate) fn leaf_view(&self, leaf: &str) -> Option<AnyView> {
        if let Some(task) = browser_target(leaf) {
            return self.browser_view(task).map(|v| v.clone().into());
        }
        match diff_target(leaf) {
            Some(terminal) => self.diffs.get(terminal).map(|v| v.clone().into()),
            None => self.views.get(leaf).map(|v| v.clone().into()),
        }
    }

    /// Opens the diff of the task of `cwd` right of `terminal`'s pane, or focuses the one open:
    /// true when it opened. `None` when no tab holds `terminal`.
    pub fn show_diff(
        &mut self,
        terminal: &str,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let before = self.before_change();
        let opened = self.workspace.open_diff(terminal)?;
        if !self.diffs.contains_key(terminal) {
            let status = self.workspace.pane(terminal).and_then(|p| p.status.clone());
            let view = cx.new(|cx| DiffView::new(terminal, cwd, status, cx));
            self.diffs.insert(terminal.to_owned(), view);
        }
        self.after_change(before, window, cx);
        Some(opened)
    }

    /// The diff of the focused terminal, in the folder its shell is in now.
    fn show_focused_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.workspace.focused_pane() else {
            return;
        };
        let terminal = pane.address.clone();
        if let Some(cwd) = pane.cwd.clone() {
            self.show_diff(&terminal, cwd, window, cx);
        }
    }

    /// The diff of an agent the sidebar lists.
    pub(crate) fn show_diff_of(
        &mut self,
        terminal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cwd) = self.workspace.pane(terminal).and_then(|p| p.cwd.clone()) {
            self.show_diff(terminal, cwd, window, cx);
        }
    }

    /// Closes the diff pane following `terminal`.
    fn close_diff(&mut self, terminal: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.send_confirm.as_deref() == Some(terminal) {
            self.send_confirm = None;
        }
        if self
            .close_confirm
            .as_ref()
            .is_some_and(|(held, _)| held.is_diff_of(terminal))
        {
            self.close_confirm = None;
        }
        let leaf = diff_leaf(terminal);
        self.select_with(window, cx, |ws| ws.close_leaf(&leaf));
    }

    /// Each diff pane learns its terminal's status and whether it still runs; one whose leaf
    /// left every tab goes.
    fn sync_diffs(&mut self, cx: &mut Context<Self>) {
        let ws = &self.workspace;
        self.diffs
            .retain(|terminal, _| ws.tab_of(&diff_leaf(terminal)).is_some());
        // A question about a diff pane that went goes with it.
        let diffs = &self.diffs;
        if self
            .send_confirm
            .as_ref()
            .is_some_and(|t| !diffs.contains_key(t))
        {
            self.send_confirm = None;
        }
        if self
            .close_confirm
            .as_ref()
            .is_some_and(|(held, _)| matches!(held, HeldClose::Diff(t) if !diffs.contains_key(t)))
        {
            self.close_confirm = None;
        }
        if self
            .mr_offer
            .as_ref()
            .is_some_and(|o| !diffs.contains_key(o.terminal()))
        {
            self.mr_offer = None;
        }
        for (terminal, view) in &self.diffs {
            let pane = self.workspace.pane(terminal);
            let status = pane.and_then(|p| p.status.clone());
            let live = pane.is_some();
            view.update(cx, |view, cx| view.set_terminal(status, live, cx));
        }
    }

    /// `c` on a diff pane: the comment input, for the line under its cursor.
    fn open_comment(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.focused_diff() else {
            return;
        };
        let view = view.read(cx);
        let Some(target) = view.cursor_label() else {
            return;
        };
        self.palette = Some(Shown::Comment(palette::CommentInput {
            terminal: view.terminal().to_owned(),
            target,
            text: String::new(),
        }));
        cx.notify();
    }

    /// `r` on a diff pane: its comments to its agent, after a question while the agent works.
    fn send_focused(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.focused_diff() else {
            return;
        };
        let terminal = view.read(cx).terminal().to_owned();
        let working = self
            .workspace
            .pane(&terminal)
            .and_then(|p| p.status.as_ref())
            .is_some_and(|s| s.state == "working");
        let view = view.read(cx);
        if working && view.live() && !view.comments().is_empty() {
            self.palette = None;
            self.send_confirm = Some(terminal);
            cx.notify();
            return;
        }
        self.send_comments(&terminal, cx);
    }

    /// Sends the diff pane's comments with `terminal.send`, never forced: a refusal shows in
    /// its header and the comments stay.
    fn send_comments(&mut self, terminal: &str, cx: &mut Context<Self>) {
        let Some(view) = self.diffs.get(terminal).cloned() else {
            return;
        };
        let Some((text, _)) = view.update(cx, |view, cx| view.begin_send(cx)) else {
            return;
        };
        let client = self.client.clone();
        let target = terminal.to_owned();
        let sent = cx.background_spawn(async move { client.send(&target, &text).await });
        cx.spawn(async move |_, cx| {
            let result = sent.await.map_err(|e| send_refusal(&e));
            let _ = view.update(cx, |view, cx| view.send_done(result, cx));
        })
        .detach();
    }

    /// Sends or keeps the held comments, then gives the focus back.
    fn answer_send(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.send_confirm.take() else {
            return;
        };
        if accept {
            self.send_comments(&terminal, cx);
        }
        self.refocus(window, cx);
        cx.notify();
    }

    /// While a send waits, enter sends, escape keeps the comments and other keys do nothing.
    fn send_confirm_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_send(true, window, cx),
            "escape" => self.answer_send(false, window, cx),
            _ => {}
        }
    }

    /// `escape` (or close pane) on a diff pane: closes it, after a question when it holds
    /// unsent comments.
    fn close_focused_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self
            .workspace
            .focused_leaf()
            .and_then(diff_target)
            .map(str::to_owned)
        else {
            return;
        };
        self.close_diff_asking(terminal, window, cx);
    }

    /// Closes the diff pane following `terminal`, after a question when it holds unsent
    /// comments.
    fn close_diff_asking(&mut self, terminal: String, window: &mut Window, cx: &mut Context<Self>) {
        let unsent = self.unsent_in(&[diff_leaf(&terminal)], cx);
        let question = diff::discard_question(unsent);
        self.close_asking(HeldClose::Diff(terminal), question, window, cx);
    }

    /// Review comments not yet sent in the diff panes among `leaves`.
    fn unsent_in(&self, leaves: &[String], cx: &App) -> usize {
        leaves
            .iter()
            .filter_map(|leaf| diff_target(leaf))
            .filter_map(|terminal| self.diffs.get(terminal))
            .map(|view| view.read(cx).comments().len())
            .sum()
    }

    /// Closes `held` at once without a question, else asks it first. One question at a time:
    /// while another close waits, this one does nothing and everything stays open.
    fn close_asking(
        &mut self,
        held: HeldClose,
        question: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match question {
            Some(_) if self.close_confirm.is_some() => {}
            Some(question) => {
                self.palette = None;
                self.close_confirm = Some((held, question));
                cx.notify();
            }
            None => self.close_held(held, window, cx),
        }
    }

    /// Closes what `held` names, without asking.
    fn close_held(&mut self, held: HeldClose, window: &mut Window, cx: &mut Context<Self>) {
        match held {
            HeldClose::Diff(terminal) => self.close_diff(&terminal, window, cx),
            HeldClose::Tab(leaves) => {
                for leaf in leaves {
                    self.close_leaf_now(&leaf, window, cx);
                }
            }
            // Gone or no child any more while the question waited: nothing to stop.
            HeldClose::Child(address) => {
                if self.workspace.is_child(&address) {
                    self.close_leaf_now(&address, window, cx);
                }
            }
            HeldClose::Browser(task) => self.close_browser_pane(&task, window, cx),
        }
    }

    /// Closes what is held (a diff pane or tab dropping their comments, a child stopped), or
    /// keeps everything; then the focus comes back.
    fn answer_close(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((held, _)) = self.close_confirm.take() else {
            return;
        };
        if accept {
            self.close_held(held, window, cx);
        }
        self.refocus(window, cx);
        cx.notify();
    }

    /// While a close waits, enter accepts, escape keeps and other keys do nothing.
    fn close_confirm_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_close(true, window, cx),
            "escape" => self.answer_close(false, window, cx),
            _ => {}
        }
    }

    /// Answers the local API's requests that need the window, until the server goes.
    pub fn listen_api(
        &mut self,
        requests: smol::channel::Receiver<UiRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(request) = requests.recv().await {
                if this
                    .update_in(cx, |w, window, cx| w.on_ui_request(request, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_ui_request(&mut self, request: UiRequest, window: &mut Window, cx: &mut Context<Self>) {
        match request {
            // Asked of the core, not of the panes shown: a terminal that ended is gone from
            // its live list before its event reaches the workspace. While the core reconnects,
            // the old connection fails the call: "no".
            UiRequest::Live { terminal, reply } => {
                let client = self.client.clone();
                cx.background_spawn(async move {
                    let live = client
                        .list(false)
                        .await
                        .is_ok_and(|list| list.iter().any(|t| t.address == terminal));
                    let _ = reply.send(live);
                })
                .detach();
            }
            // The folder the terminal started in (`cwd`), never its foreground process's: when
            // the `sh1ft` command asks, the command itself is in the foreground.
            UiRequest::SpawnFolder { terminal, reply } => {
                let client = self.client.clone();
                cx.background_spawn(async move {
                    let folder = client.list(false).await.ok().and_then(|list| {
                        list.into_iter()
                            .find(|t| t.address == terminal)
                            .and_then(|t| t.cwd)
                    });
                    let _ = reply.send(folder);
                })
                .detach();
            }
            UiRequest::DiffShow {
                terminal,
                cwd,
                reply,
            } => {
                let answer = match self.show_diff(&terminal, cwd, window, cx) {
                    Some(opened) => Ok(DiffShowResult { opened }),
                    None => Err(ApiError {
                        code: ErrorCode::Internal,
                        message: "this terminal has no pane in the window".into(),
                        detail: None,
                    }),
                };
                let _ = reply.send(answer);
            }
            UiRequest::Child {
                caller,
                call,
                family,
                reply,
            } => self.child_call(caller, call, family, reply, window, cx),
            UiRequest::Browser {
                caller,
                call,
                reply,
            } => self.browser_call(caller, call, reply, window, cx),
        }
    }

    /// `Quit`, or the window closing: asks first while agents work or review comments are
    /// unsent, else quits.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.quitting || self.quit_confirm.is_some() {
            return;
        }
        let busy = self.busy_agents();
        let unsent = self.unsent_comments(cx);
        if busy == 0 && unsent == 0 {
            self.quit(cx);
            return;
        }
        self.palette = None;
        self.quit_confirm = Some((busy, unsent));
        cx.notify();
    }

    /// Quits, or gives the focus back to the terminal in front.
    fn answer_quit(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_confirm.take().is_none() {
            return;
        }
        if accept {
            self.quit(cx);
        } else {
            self.refocus(window, cx);
        }
        cx.notify();
    }

    /// While a quit waits, enter quits, escape stays and other keys do nothing.
    fn quit_confirm_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "enter" => self.answer_quit(true, window, cx),
            "escape" => self.answer_quit(false, window, cx),
            _ => {}
        }
    }

    /// Stops every terminal and the core, leaves the clean-quit marker, ends every task browser
    /// side by side, then quits the app. A core that fails or takes longer than
    /// [`STOP_TIMEOUT`] gets no marker: the next launch reattaches what still runs. The marker
    /// never waits for a browser: the browsers get their own bound, and a Chromium still
    /// closing when it passes exits with the app, which closes its pipe; the next launch sweeps
    /// its profile.
    fn quit(&mut self, cx: &mut Context<Self>) {
        self.quitting = true;
        // A reconnect under way would start a core after this one stopped.
        self.reconnecting = None;
        let client = self.client.clone();
        let run = self.settings.core.as_ref().map(|core| run_dir(&core.paths));
        let tokens = cx.try_global::<ApiTokens>().cloned();
        let server = cx.try_global::<ApiServer>().map(|s| s.0.clone());
        let mr_jobs = cx.try_global::<ApiHandler>().map(|h| h.0.mr_jobs());
        cx.spawn(async move |this, cx| {
            // The wait for a push can be long (its hooks run): say why nothing happens yet, as
            // soon as a merge request is seen at work.
            api_work_settled(server, mr_jobs, || {
                let _ = this.update(cx, |w, cx| {
                    w.show_banner(diff::mr::Banner::note(MR_WAIT_NOTICE), cx);
                });
            })
            .await;
            let stop = cx.background_spawn(async move { stop_everything(&client).await });
            let terminals_timer = cx.background_executor().timer(STOP_TIMEOUT);
            let browsers_timer = cx.background_executor().timer(browsers::END_TIMEOUT);
            let terminals = async move {
                let stopped = matches!(
                    future::select(stop, terminals_timer).await,
                    Either::Left((Ok(()), _))
                );
                if stopped && let Some(run) = run {
                    // Every terminal is gone: no token stands for one any more.
                    if let Some(tokens) = tokens {
                        tokens.lock().clear();
                    }
                    let _ = mark_clean_quit(&run);
                }
            };
            // The browsers end side by side, and side by side with the terminals.
            let browsers = async {
                loop {
                    let ends = this
                        .update(cx, |w, cx| w.end_every_browser(cx))
                        .unwrap_or_default();
                    if ends.is_empty() {
                        break;
                    }
                    future::join_all(ends).await;
                }
            };
            {
                let browsers = std::pin::pin!(browsers);
                future::join(terminals, future::select(browsers, browsers_timer)).await;
            }
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    pub(crate) fn prefix_chip(&self) -> Option<String> {
        let prefix = self.prefix.as_ref().filter(|p| p.is_pending())?;
        Some(crate::keymap::prefix_label(prefix.trigger()))
    }

    pub fn palette_open(&self) -> bool {
        self.palette.is_some()
    }

    /// The palette's query, None unless the command list is open.
    pub fn palette_query(&self) -> Option<&str> {
        match &self.palette {
            Some(Shown::Commands(p)) => Some(&p.query),
            _ => None,
        }
    }

    /// The task the launcher is scoped to, after `Tab` on its row.
    pub fn palette_scope(&self) -> Option<u64> {
        match &self.palette {
            Some(Shown::Commands(p)) => p.scope(),
            _ => None,
        }
    }

    fn open_palette(&mut self, cx: &mut Context<Self>) {
        let defaults = sh1ft_config::Config::default();
        let state = cx.try_global::<ConfigState>();
        let config = state.map_or(&defaults, |s| &s.config);
        let problems = state.map_or(0, |s| s.problems.len());
        let entries = palette::entries(&self.workspace, problems, &config.theme);
        let (cwd, project) = palette::start_place(&self.workspace, &self.settings.home);
        let choice = palette::sources::agent_choice(cx).0;
        let launcher = PaletteState::new(entries)
            .with_agents(palette::sources::session_agents(cx))
            .remembering(choice)
            .starting_in(cwd, project);
        self.palette = Some(Shown::Commands(Box::new(launcher)));
        self.load_palette_sources(cx);
        cx.notify();
    }

    /// `+ Add` and `cmd-alt-s`: the palette in its `Add` mode.
    pub(crate) fn open_add_palette(&mut self, cx: &mut Context<Self>) {
        let entries = palette::add_entries(&self.workspace, workspace::now_ms());
        self.palette = Some(Shown::Commands(Box::new(PaletteState::add(entries))));
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_loads.clear();
        if self.palette.take().is_some() {
            self.refocus(window, cx);
            cx.notify();
        }
    }

    /// The focus back on the pane in front (a terminal or a diff), or the window without one.
    fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.focused_diff() {
            view.read(cx).focus_handle(cx).focus(window);
            return;
        }
        let browser = self.workspace.focused_leaf().and_then(browser_target);
        if let Some(view) = browser.and_then(|task| self.browser_view(task)) {
            view.read(cx).focus_handle(cx).focus(window);
            return;
        }
        match self.selected_view() {
            Some(view) => view.read(cx).focus_handle().focus(window),
            None => self.focus.focus(window),
        }
    }

    /// While the palette is open every key is its own: none reaches the pane.
    fn palette_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if matches!(self.palette, Some(Shown::Token(_))) {
            return self.token_key(event, window, cx);
        }
        let key = &event.keystroke;
        let m = key.modifiers;
        if let Some(Shown::Comment(input)) = self.palette.as_mut() {
            match key.key.as_str() {
                "escape" => return self.close_palette(window, cx),
                "enter" => {
                    let (terminal, text) = (input.terminal.clone(), input.text.clone());
                    self.close_palette(window, cx);
                    if let Some(view) = self.diffs.get(&terminal) {
                        view.update(cx, |view, cx| view.add_comment(&text, cx));
                    }
                    return;
                }
                "backspace" => {
                    input.text.pop();
                }
                "space" if !(m.control || m.alt || m.platform) => input.text.push(' '),
                _ => {
                    if let Some(text) = palette::typed(key) {
                        input.text.push_str(&text);
                    }
                }
            }
            cx.notify();
            return;
        }
        let Some(Shown::Commands(p)) = self.palette.as_mut() else {
            if key.key == "escape" || key.key == "enter" {
                self.close_palette(window, cx);
            }
            return;
        };
        match key.key.as_str() {
            // A scoped list goes back to everything; only then does `escape` close.
            "escape" => {
                if !p.back() {
                    return self.close_palette(window, cx);
                }
            }
            "tab" if !(m.control || m.alt || m.platform || m.shift) => p.tab(),
            "enter" => {
                // `cmd-enter` runs the start row from anywhere in the list.
                let chosen = if m.platform {
                    match p.start_row() {
                        Some(start) => Some(start.clone()),
                        // No start row (a blank query, a scope, `+ Add`): nothing to run.
                        None => return,
                    }
                } else {
                    p.chosen().cloned()
                };
                self.palette = None;
                self.refocus(window, cx);
                if let Some(entry) = chosen {
                    self.run_entry(entry, window, cx);
                }
                cx.notify();
                return;
            }
            "up" => p.move_by(-1),
            "down" => p.move_by(1),
            "p" if m.control => p.move_by(-1),
            "n" if m.control => p.move_by(1),
            // On an empty query a scoped list goes back to everything first.
            "backspace" => {
                if !(p.query.is_empty() && p.back()) {
                    p.backspace();
                }
            }
            "space" if !(m.control || m.alt || m.platform) => p.type_text(" "),
            _ => {
                if let Some(text) = palette::typed(key) {
                    p.type_text(&text);
                }
            }
        }
        cx.notify();
    }

    /// Runs the palette's chosen entry, the palette already closed: its loads stop.
    fn run_entry(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_loads.clear();
        match entry {
            Entry::Action {
                run: Command::Action(action),
                ..
            } => window.dispatch_action(action, cx),
            Entry::Action {
                run: Command::Text(text),
                ..
            } => self.send_text(&text, cx),
            Entry::Tab { id, .. } => {
                self.select_with(window, cx, |ws| ws.select(id));
            }
            Entry::OpenConfig => open_config(cx),
            Entry::Problems(_) => self.show_problems(cx),
            Entry::AddGitLabToken => self.open_token_input(cx),
            Entry::Appearance { mode, .. } => {
                crate::appearance::set_mode(cx, mode);
                self.select_with(window, cx, |ws| ws.appearance = mode);
            }
            Entry::AddDiff { terminal } => self.show_diff_of(&terminal, window, cx),
            Entry::AddNvim => self.run_beside(vec!["nvim".into()], window, cx),
            Entry::AddShell => self.run_shell(Some(Dir::Row), window, cx),
            Entry::AddBrowser => self.add_browser_pane(window, cx),
            Entry::MovePane { leaf, to, .. } => self.select_with(window, cx, |ws| {
                ws.move_leaf(&leaf, to);
            }),
            Entry::Pane { leaf, .. } => self.select_address(&leaf, window, cx),
            Entry::Branch { root, name, .. } => self.run_branch(name, root, window, cx),
            Entry::MergeRequest { url, host, .. } => {
                if palette::sources::mr_url_opens(&url, &host) {
                    cx.open_url(&url);
                }
            }
            Entry::TaskAction { task, action } => self.run_task_action(task, action, window, cx),
            Entry::StartTask {
                query, cwd, agent, ..
            } => self.run_start_task(agent.as_ref(), &query, cwd, window, cx),
        }
    }

    /// The prefix machine sees every key the keymap did not bind, before the focused pane: GPUI
    /// runs a bound key's action first.
    fn prefix_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_confirm.is_some() {
            self.quit_confirm_key(event, window, cx);
            return;
        }
        if self.send_confirm.is_some() {
            self.send_confirm_key(event, window, cx);
            return;
        }
        if self.close_confirm.is_some() {
            self.close_confirm_key(event, window, cx);
            return;
        }
        if self.mr_offer.is_some() {
            self.offer_key(event, window, cx);
            return;
        }
        if self.confirm.is_some() {
            self.confirm_key(event, window, cx);
            return;
        }
        if self.palette.is_some() {
            self.palette_key(event, window, cx);
            return;
        }
        let Some(prefix) = self.prefix.as_mut() else {
            return;
        };
        let was_pending = prefix.is_pending();
        let outcome = prefix.on_key(&event.keystroke, Instant::now());
        let now_pending = prefix.is_pending();
        match outcome {
            PrefixOutcome::PassThrough => {}
            PrefixOutcome::Consumed => cx.stop_propagation(),
            PrefixOutcome::Run(Command::Action(action)) => {
                cx.stop_propagation();
                window.dispatch_action(action, cx);
            }
            PrefixOutcome::Run(Command::Text(text)) => {
                cx.stop_propagation();
                self.send_text(&text, cx);
            }
            PrefixOutcome::SendPrefix => {
                cx.stop_propagation();
                // The key as typed: it carries the character a printable prefix types.
                if let Some(view) = self.selected_view() {
                    view.update(cx, |view, cx| view.send_keystroke(&event.keystroke, cx));
                }
            }
        }
        if was_pending != now_pending {
            self.hints_shown = false;
            self.hints_timer = now_pending.then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HINTS_DELAY).await;
                    let _ = this.update(cx, |w, cx| {
                        w.hints_shown = w.prefix_pending();
                        cx.notify();
                    });
                })
            });
            cx.notify();
        }
    }

    fn send_text(&self, text: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.selected_view() {
            view.update(cx, |view, cx| view.send_text(text, cx));
        }
    }

    pub fn view(&self, address: &str) -> Option<&Entity<TerminalView>> {
        self.views.get(address)
    }

    /// The selected tab's layout area, from the center's top left corner. It reaches half a gap
    /// past each edge: every pane gives up half a gap on each side (`panes::card`), so the outer
    /// cards line up with the center's edges and two neighbors sit a whole gap apart.
    /// The panes' motion and the time of the frame being drawn, for the shelf chips.
    pub(crate) fn pane_motion(&self) -> (&panes::PaneMotion, Instant) {
        (&self.motion, self.frame_time)
    }

    pub(crate) fn center_area(&self) -> Rect {
        let half = theme::GAP / 2.;
        Rect {
            x: -half,
            y: -half,
            w: f32::from(self.center.width) + theme::GAP,
            h: f32::from(self.center.height) + theme::GAP,
        }
    }

    /// Where a pane lies in its tab: the whole center when it is zoomed.
    fn pane_area(&self, address: &str) -> Option<Rect> {
        let tab = self.workspace.tab_of(address)?;
        let area = self.center_area();
        if tab.zoomed && tab.focused == address {
            return Some(panes::card(area));
        }
        tab.layout
            .rects(area)
            .into_iter()
            .find(|(a, _)| a == address)
            .map(|(_, r)| panes::card(r))
    }

    /// The sidebar's width on screen, 0 when collapsed; the live width while its edge is held.
    pub fn sidebar_width(&self) -> f32 {
        match self.sidebar_drag {
            Some(drag) if !self.workspace.sidebar.collapsed => drag.width(),
            _ => shown_width(&self.workspace.sidebar, self.viewport),
        }
    }

    /// Where the terminals' area starts in the window, for the layout and the hit tests alike.
    pub fn center_origin(&self) -> (f32, f32) {
        center_origin_for(self.sidebar_width())
    }

    /// A pane's bounds in the window, as last laid out.
    pub fn pane_rect(&self, address: &str) -> Option<Bounds<Pixels>> {
        let r = self.pane_area(address)?;
        let (x, y) = self.center_origin();
        Some(Bounds::new(
            point(px(x + r.x), px(y + r.y)),
            size(px(r.w), px(r.h)),
        ))
    }

    pub fn has_view(&self, address: &str) -> bool {
        self.views.contains_key(address)
    }

    pub fn selected_view(&self) -> Option<&Entity<TerminalView>> {
        self.views.get(self.workspace.focused_address()?)
    }

    fn on_event(
        &mut self,
        generation: u64,
        event: &sh1ft_hc::CoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        if *event == sh1ft_hc::CoreEvent::Closed {
            return self.core_lost(generation, window, cx);
        }
        let before = self.before_change();
        // Without the API there is no token to drop: no list to keep.
        let panes_before: Vec<String> = if cx.has_global::<ApiTokens>() {
            self.workspace
                .panes
                .iter()
                .filter(|p| !p.finished)
                .map(|p| p.address.clone())
                .collect()
        } else {
            Vec::new()
        };
        for effect in self.workspace.apply(event) {
            match effect {
                Effect::Remove(address) => {
                    let client = self.client.clone();
                    cx.background_spawn(async move {
                        let _ = client.rm(&address).await;
                    })
                    .detach();
                }
                Effect::Attach(address) => self.attach(&address, window, cx),
                // The view keeps its last screen until the new stream repaints it.
                Effect::Detach(_) => {}
                Effect::Announce(address) => self.announce(&address),
            }
        }
        // A pane gone for any reason (finished, removed, stale) takes its view along, and its
        // token: nothing may act as that terminal any more. A failed child command its task
        // still holds keeps its view, its last screen, and nothing else.
        let ws = &self.workspace;
        self.views.retain(|address, _| ws.shows(address));
        self.watches.retain(|address, _| ws.shows(address));
        if let Some(tokens) = cx.try_global::<ApiTokens>() {
            for gone in panes_before.iter().filter(|a| !ws.runs(a)) {
                tokens.lock().forget_terminal(gone);
            }
        }
        if matches!(event, sh1ft_hc::CoreEvent::Snapshot(_)) && !self.snapshot_seen {
            self.snapshot_seen = true;
            if self.settings.first_shell && self.workspace.panes.is_empty() {
                self.run_shell(None, window, cx);
            }
        }
        let appeared: Vec<String> = self
            .pending
            .iter()
            .filter(|a| self.workspace.pane(a).is_some())
            .cloned()
            .collect();
        for address in appeared {
            self.pending.remove(&address);
            self.workspace.focus(&address);
        }
        self.after_change(before, window, cx);
    }

    /// How many times the panes faded in at their place (tests: each a change of layout under
    /// Reduce motion).
    pub fn pane_fades(&self) -> u64 {
        self.motion.fades()
    }

    /// The tasks the sidebar draws, by id, top to bottom.
    pub fn sidebar_rows(&self) -> Vec<u64> {
        sidebar::drawn(&self.workspace, &self.workspace.sidebar)
    }

    pub(crate) fn toggle_section(&mut self, key: &str, cx: &mut Context<Self>) {
        self.workspace
            .sidebar
            .toggle(key, sidebar::opens_by_default(key));
        // Under Reduce motion the fold snaps.
        if !panes::reduce_motion() {
            let opening = self
                .workspace
                .sidebar
                .is_open(key, sidebar::opens_by_default(key));
            self.folds.insert(key.to_owned(), (opening, Instant::now()));
        }
        if let Some(path) = &self.settings.ui_path {
            let _ = self.workspace.save(path);
        }
        cx.notify();
    }

    /// Hides the sidebar, or shows it again at its last width; `ui.json` keeps the state.
    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_drag = None;
        self.arm_slide();
        self.workspace.sidebar.toggle_collapsed();
        if let Some(path) = &self.settings.ui_path {
            let _ = self.workspace.save(path);
        }
        cx.notify();
    }

    /// The sidebar's next change of width slides, or fades the panes under Reduce motion.
    fn arm_slide(&mut self) {
        if !self.motion.fade_instead() {
            self.slide.arm();
        }
    }

    /// What `ui.json` keeps.
    fn saved_state(&self) -> Saved {
        self.workspace.saved()
    }

    /// What a change is measured against: what `ui.json` keeps, and the panes shown.
    fn before_change(&self) -> Before {
        Before {
            saved: self.saved_state(),
            shown: self.shown_layout(),
        }
    }

    /// The selected task's panes as laid out: its id, its tree, whether one fills it.
    fn shown_layout(&self) -> Option<(u64, Layout, bool)> {
        self.workspace
            .selected_tab()
            .map(|t| (t.id, t.layout.clone(), t.zoomed))
    }

    /// Gives the selected tab's panes their views, focuses the focused one, dims the others,
    /// saves what changed, redraws.
    fn after_change(&mut self, before: Before, window: &mut Window, cx: &mut Context<Self>) {
        // A change of layout eases into place. A core event that leaves it as it was (a title,
        // a status, a size) arms nothing: during a divider drag or a window resize, which never
        // come here, it would make the cards lag behind, and under Reduce motion fade them.
        if self.shown_layout() != before.shown {
            self.motion.arm(Arm::PANES);
        }
        let before = before.saved;
        let ws = &self.workspace;
        // The core refuses to attach a finished terminal: a failed child keeps what it had.
        let viewless = |p: &workspace::Pane| p.live && !p.finished && p.view == ViewState::None;
        let mut viewless_leaves: Vec<String> = ws
            .selected_tab()
            .map(|tab| {
                tab.layout
                    .leaves()
                    .into_iter()
                    .filter(|a| ws.pane(a).is_some_and(viewless))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // Every running child a task holds, shelved or in an unselected task, gets its view
        // now: the core attaches no finished terminal, so a command that fails keeps the last
        // screen only this view saw.
        let children = ws
            .tabs
            .iter()
            .flat_map(|t| t.leaves())
            .filter(|a| ws.is_child(a))
            .filter(|a| ws.pane(a).is_some_and(viewless))
            .map(str::to_owned)
            .filter(|a| !viewless_leaves.contains(a))
            .collect::<Vec<_>>();
        viewless_leaves.extend(children);
        for address in viewless_leaves {
            self.attach(&address, window, cx);
        }
        self.update_dims(cx);
        self.workspace.mark_seen();
        self.sync_diffs(cx);
        self.end_closed_tasks_browsers(cx);
        self.sync_browser_panes(cx);
        // Only a change of pane moves the keyboard focus: a core event leaves it where it is. A
        // removed view held the focus: the window takes it so its keys still work.
        let focused = self.workspace.focused_leaf().map(str::to_owned);
        if focused != self.last_focused {
            self.refocus(window, cx);
            self.last_focused = focused;
        }
        if self.saved_state() != before
            && let Some(path) = &self.settings.ui_path
        {
            let _ = self.workspace.save(path);
        }
        cx.notify();
    }

    /// Dims the selected tab's panes but the focused one; a lone pane never dims.
    fn update_dims(&self, cx: &mut Context<Self>) {
        let tab = self.workspace.selected_tab();
        let split = tab.is_some_and(|t| !t.zoomed && t.layout.leaves().len() > 1);
        for (address, view) in &self.views {
            let dimmed =
                split && tab.is_some_and(|t| t.focused != *address && t.layout.contains(address));
            view.update(cx, |view, cx| view.set_dimmed(dimmed, cx));
        }
    }

    /// Opens a stream for `address` and gives it a view, reusing none: the core repaints the
    /// screen and its scrollback on attach.
    fn attach(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.set_view(address, ViewState::Attached);
        let client = self.client.clone();
        // The size the view will get, so the program is not squeezed to a default and back.
        self.viewport = viewport_width(window);
        self.center = center_of(window, self.sidebar_width());
        let area = panes::terminal_rect(
            self.pane_area(address)
                .unwrap_or_else(|| panes::card(self.center_area())),
        );
        let (cols, rows) = sh1ft_term::grid_for(size(px(area.w), px(area.h)), window, cx);
        let request = AttachRequest {
            terminal: address.to_owned(),
            cols,
            rows,
            history: SCROLLBACK as u32,
        };
        let address = address.to_owned();
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let stream = client.attach(request).await;
            let _ = this.update_in(cx, |w, window, cx| {
                // A stream from a core that went away meanwhile: the reconnection attaches again.
                if w.generation != generation {
                    return;
                }
                match stream {
                    Ok(stream) => w.show(&address, stream, window, cx),
                    Err(_) => w.workspace.set_view(&address, ViewState::Detached),
                }
            });
        })
        .detach();
    }

    fn show(&mut self, address: &str, stream: Stream, window: &mut Window, cx: &mut Context<Self>) {
        // The pane went away while the attach ran: dropping the stream closes it.
        if self.workspace.pane(address).is_none() {
            return;
        }
        let io = term_io(stream, cx);
        let view = cx.new(|cx| {
            let mut view = TerminalView::new(io, SCROLLBACK, view_options(cx), cx);
            view.set_corner_radius(theme::PANE_RADIUS, cx);
            view
        });
        let watched = address.to_owned();
        let subscription = cx.subscribe(&view, move |w, view, event, cx| {
            if let TerminalEvent::ConfirmPaste(text) = event {
                w.confirm = Some((view, text.clone()));
                cx.notify();
                return;
            }
            // The stream ended while the terminal lives on (its program was lost): wait for the
            // core's `restarted`, whose Attach replaces this view.
            if *event == TerminalEvent::Closed
                && w.views.get(&watched) == Some(&view)
                && w.workspace.pane(&watched).is_some()
            {
                w.workspace.set_view(&watched, ViewState::Detached);
            }
        });
        self.watches.insert(address.to_owned(), subscription);
        if self.workspace.focused_address() == Some(address) {
            view.read(cx).focus_handle().focus(window);
        }
        self.views.insert(address.to_owned(), view);
        self.update_dims(cx);
        cx.notify();
    }

    /// Selects the terminal a `terminal.run` reply names, or waits for its `created` event.
    pub fn adopt(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.pane(address).is_some() {
            // Selected now: an older tab still on its way must not take it back.
            self.pending.clear();
            self.select_address(address, window, cx);
        } else {
            self.pending.insert(address.to_string());
        }
    }

    /// Another new tab already adopted sits right of `address`'s tab: it keeps the selection.
    fn adopted_further_right(&self, address: &str) -> bool {
        let index = |a: &str| {
            let tab = self.workspace.tab_of(a)?;
            self.workspace.tabs.iter().position(|t| t.id == tab.id)
        };
        let Some(adopted) = self.adopted.as_deref().filter(|a| *a != address) else {
            return false;
        };
        match (index(adopted), index(address)) {
            (Some(a), Some(b)) => a > b,
            // Still on its way: its tab will open last.
            (None, _) => self.pending.contains(adopted),
            (Some(_), None) => false,
        }
    }

    /// Starts a login shell in the focused pane's folder (else home): in a new tab, or beside the
    /// focused pane when `split` says how. Focused once it exists.
    pub(crate) fn run_shell(
        &mut self,
        split: Option<Dir>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self.focused_cwd();
        self.start(
            split,
            Recipe {
                argv: vec![],
                cwd,
                launch: Launch::Script,
            },
            window,
            cx,
        );
    }

    /// `+ Add`'s programs: `argv` through the login shell, in the focused pane's folder, right
    /// of it.
    fn run_beside(&mut self, argv: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.focused_cwd();
        self.start(
            Some(Dir::Row),
            Recipe {
                argv,
                cwd,
                launch: Launch::Script,
            },
            window,
            cx,
        );
    }

    /// The focused terminal's folder (the one a focused diff pane follows, else the task's
    /// first terminal), else home.
    fn focused_cwd(&self) -> PathBuf {
        self.workspace
            .focused_terminal()
            .and_then(|p| p.cwd.clone())
            .unwrap_or_else(|| self.settings.home.clone())
    }

    fn start(
        &mut self,
        split: Option<Dir>,
        recipe: Recipe,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The quit has listed the terminals it stops: one started now would outlive it.
        if self.quitting {
            return;
        }
        let (env, issued) = new_shell_env(cx);
        let request = RunRequest {
            argv: launch_argv(&self.settings.shell, &recipe),
            cwd: Some(recipe.cwd),
            env,
            labels: BTreeMap::from([(LABEL.into(), "1".into())]),
            keep: true,
            ..RunRequest::default()
        };
        let client = self.client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(info) = run_with_token(&client, request, issued, None).await else {
                return;
            };
            let _ = this.update_in(cx, |w, window, cx| match split {
                Some(dir) => w.select_with(window, cx, |ws| ws.split_focused(dir, &info.address)),
                None if w.adopted_further_right(&info.address) => {}
                None => {
                    w.adopted = Some(info.address.clone());
                    w.adopt(&info.address, window, cx);
                }
            });
        })
        .detach();
    }

    fn close_pane(&mut self, _: &ClosePane, window: &mut Window, cx: &mut Context<Self>) {
        self.close_focused(window, cx);
    }

    /// `cmd-w`: closes the focused pane, after a question when it is a diff pane holding unsent
    /// comments.
    fn close_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A chip that left the shelf under the mouse says nothing of its leaving.
        let chip = self
            .hovered_chip
            .as_ref()
            .filter(|leaf| self.workspace.shelf_chips().contains(leaf));
        if let Some(task) = chip.and_then(|leaf| browser_target(leaf)) {
            return self.close_browser_asking(task.to_owned(), window, cx);
        }
        if self.focused_diff().is_some() {
            return self.close_focused_diff(window, cx);
        }
        if let Some(leaf) = self.workspace.focused_leaf().map(str::to_owned) {
            self.close_address(&leaf, window, cx);
        }
    }

    fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        let addresses: Vec<String> = self
            .workspace
            .selected_tab()
            .map(|t| t.leaves().into_iter().map(str::to_owned).collect())
            .unwrap_or_default();
        // One question for the whole tab, before any of it closes; its children stop with it.
        let unsent = self.unsent_in(&addresses, cx);
        let question = diff::discard_question(unsent);
        self.close_asking(HeldClose::Tab(addresses), question, window, cx);
    }

    fn focus_dir(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.center_area();
        self.select_with(window, cx, |ws| ws.focus_dir(dir, area));
    }

    /// Swaps the focused pane with its neighbor across `dir`; both glide to their places.
    fn move_pane(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.center_area();
        self.motion.arm(Arm::DROP);
        self.select_with(window, cx, |ws| {
            ws.move_focused(dir, area);
        });
    }

    /// Where a dragged pane would drop: the pane under `at` (the panes area's coordinates, `None`
    /// off the area) and the zone there, in the task it comes from only.
    pub(crate) fn drag_pane_over(
        &mut self,
        drag: &panes::PaneDrag,
        at: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let area = self.center_area();
        let drop = at.and_then(|(x, y)| {
            let tab = self
                .workspace
                .selected_tab()
                .filter(|t| t.id == drag.tab && !t.zoomed)?;
            panes::drop_target(&tab.layout.rects(area), &drag.leaf, x, y, true)
        });
        let source = Some(drag.leaf.clone());
        if drop != self.drop || source != self.drag_source {
            self.drop = drop;
            self.drag_source = source;
            cx.notify();
        }
    }

    /// Drops a dragged pane where the preview shows: swapped with the pane under it, or beside
    /// it. It glides from the preview to its place, the others to theirs.
    pub(crate) fn drop_pane(
        &mut self,
        drag: &panes::PaneDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.end_preview();
        let Some((target, zone)) = self.drop.take() else {
            cx.notify();
            return;
        };
        if self.workspace.selected_tab().map(|t| t.id) != Some(drag.tab) {
            cx.notify();
            return;
        }
        self.land_from(&drag.leaf, preview);
        let leaf = drag.leaf.clone();
        self.select_with(window, cx, |ws| {
            match zone {
                panes::Zone::Swap => ws.swap_leaves(&leaf, &target),
                panes::Zone::Side(side) => ws.move_beside(&leaf, &target, side),
            };
        });
    }

    /// Ends a drag's preview: where it was drawn last, if it was.
    fn end_preview(&mut self) -> Option<Rect> {
        self.drag_source = None;
        let preview = self
            .motion
            .preview
            .get("preview")
            .map(|t| t.at(Instant::now()));
        self.motion.preview.clear();
        preview
    }

    /// Arms the drop's motion, with `leaf` gliding from the preview's card to its place.
    fn land_from(&mut self, leaf: &str, preview: Option<Rect>) {
        if let Some(from) = preview.filter(|_| !panes::reduce_motion()) {
            let from = panes::uncard(from);
            let now = Instant::now();
            self.motion.cards.enter(leaf, from, from, now, Arm::DROP);
        }
        self.motion.arm(Arm::DROP);
    }

    /// Where a dragged task row would drop: beside the selected task's pane under `at`, its one
    /// card when filled; a row never swaps.
    pub(crate) fn drag_row_over(&mut self, at: Option<(f32, f32)>, cx: &mut Context<Self>) {
        let area = self.center_area();
        let drop = at.and_then(|(x, y)| {
            let tab = self.workspace.selected_tab()?;
            panes::drop_target(&panes::tab_rects(tab, area), "", x, y, false)
        });
        if drop != self.drop {
            self.drop = drop;
            cx.notify();
        }
    }

    /// Drops a task's row where the preview shows: its focused pane joins the selected task.
    pub(crate) fn drop_dragged_row(
        &mut self,
        drag: &panes::RowDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.end_preview();
        match self.drop.take() {
            Some((target, panes::Zone::Side(side))) => {
                self.drop_row_from(drag.task, &target, side, preview, window, cx)
            }
            _ => cx.notify(),
        }
    }

    /// Moves task `task`'s focused pane beside `target`, on `side`, into `target`'s task; a task
    /// or pane gone since the drag began does nothing.
    pub fn drop_row(
        &mut self,
        task: u64,
        target: &str,
        side: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_row_from(task, target, side, None, window, cx);
    }

    fn drop_row_from(
        &mut self,
        task: u64,
        target: &str,
        side: Direction,
        preview: Option<Rect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaf = self
            .workspace
            .tabs
            .iter()
            .find(|t| t.id == task)
            .map(|t| t.focused.clone())
            .filter(|leaf| self.workspace.tab_of(leaf).is_some_and(|t| t.id == task));
        let Some(leaf) = leaf else {
            cx.notify();
            return;
        };
        self.land_from(&leaf, preview);
        self.select_with(window, cx, |ws| {
            ws.move_leaf_to(&leaf, target, side);
        });
    }

    /// The pane being dragged, and where it would drop.
    pub(crate) fn pane_drag(&self) -> (Option<&str>, Option<&(String, panes::Zone)>) {
        (self.drag_source.as_deref(), self.drop.as_ref())
    }

    fn resize(&mut self, dir: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.center_area();
        let min = min_pane(window, cx);
        self.select_with(window, cx, |ws| {
            ws.resize_focused(dir, area, min);
        });
    }

    pub(crate) fn start_drag(&mut self, drag: DividerDrag) {
        self.dragging = Some(drag);
    }

    /// Follows the mouse while a divider is held; the button up (seen here or on the next move)
    /// ends the drag and saves the layout.
    fn drag_to(
        &mut self,
        position: Point<Pixels>,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.dragging.clone() else {
            return;
        };
        if !held {
            self.end_drag();
            return;
        }
        let (left, top) = self.center_origin();
        let x = f32::from(position.x) - left;
        let y = f32::from(position.y) - top;
        let area = self.center_area();
        let min = min_pane(window, cx);
        if let Some(tab) = self.workspace.tab_mut(drag.tab)
            && tab
                .layout
                .set_ratio(&drag.path, drag.ratio_at(x, y), area, min)
        {
            cx.notify();
        }
    }

    fn end_drag(&mut self) {
        if self.dragging.take().is_some()
            && let Some(path) = &self.settings.ui_path
        {
            let _ = self.workspace.save(path);
        }
    }

    /// A press on the sidebar's edge: the second click of a double-click resets the width, a
    /// first one holds the edge.
    pub(crate) fn start_sidebar_drag(
        &mut self,
        position: Point<Pixels>,
        clicks: usize,
        cx: &mut Context<Self>,
    ) {
        if clicks == 2 {
            self.sidebar_drag = None;
            self.workspace.sidebar.set_width(theme::SIDEBAR_WIDTH);
            self.save_ui();
            cx.notify();
            return;
        }
        let width = self.sidebar_width();
        self.sidebar_drag = Some(SidebarDrag {
            to: sidebar::Drag::Width(width),
            pointer: position,
            grab: f32::from(position.x) - width,
            from: width,
        });
        cx.notify();
    }

    /// The widest the sidebar may go: what leaves the selected tab's panes their narrowest, and
    /// the terminals at least [`theme::CENTER_FLOOR`].
    fn sidebar_cap(&self, window: &Window, cx: &App) -> f32 {
        let columns = self
            .workspace
            .selected_tab()
            .map_or(1, |tab| if tab.zoomed { 1 } else { tab.layout.columns() });
        let panes = min_pane(window, cx).0 * columns as f32;
        // Never wider than a narrow window draws it, so letting go does not jump back.
        viewport_width(window) - theme::MAIN_PAD - panes.max(theme::CENTER_FLOOR)
    }

    /// Follows the pointer while the sidebar's edge is held: the panes are laid out at the live
    /// width on every move. The button up, seen here or on the root, ends the drag.
    fn sidebar_drag_to(
        &mut self,
        position: Point<Pixels>,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag else {
            return;
        };
        if !held {
            self.end_sidebar_drag(cx);
            return;
        }
        let cap = self.sidebar_cap(window, cx);
        self.sidebar_drag = Some(SidebarDrag {
            to: sidebar::drag_to(f32::from(position.x) - drag.grab, cap),
            pointer: position,
            ..drag
        });
        cx.notify();
    }

    /// Lets the sidebar's edge go: it keeps the live width, or hides at the width it had.
    /// `ui.json` is written here only, once per drag.
    fn end_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.sidebar_drag.take() else {
            return;
        };
        if drag.to == sidebar::Drag::Hide {
            self.arm_slide();
        }
        let prefs = &mut self.workspace.sidebar;
        let changed = match drag.to {
            sidebar::Drag::Hide => {
                prefs.collapsed = true;
                true
            }
            sidebar::Drag::Width(width) if width == drag.from => false,
            sidebar::Drag::Width(width) => {
                let before = prefs.width();
                prefs.set_width(width);
                prefs.width() != before
            }
        };
        if changed {
            self.save_ui();
        }
        cx.notify();
    }

    /// Writes `ui.json`, when the window has one.
    fn save_ui(&self) {
        if let Some(path) = &self.settings.ui_path {
            let _ = self.workspace.save(path);
        }
    }

    /// Closes a leaf as [`WorkspaceWindow::close_leaf_now`] says; a diff pane holding unsent
    /// comments asks first, and so does a child that works or waits for the owner.
    pub(crate) fn close_address(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(terminal) = diff_target(address) {
            return self.close_diff_asking(terminal.to_owned(), window, cx);
        }
        if let Some(task) = browser_target(address) {
            return self.close_browser_asking(task.to_owned(), window, cx);
        }
        if self.workspace.is_child(address) {
            let question = self
                .workspace
                .pane(address)
                .and_then(crate::sections::stop_question);
            let held = HeldClose::Child(address.to_owned());
            return self.close_asking(held, question, window, cx);
        }
        self.close_leaf_now(address, window, cx);
    }

    /// Closes a leaf without asking: a diff pane closes, a child leaves its task for good and
    /// is killed if it still runs, any other terminal is killed.
    fn close_leaf_now(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(terminal) = diff_target(address) {
            let terminal = terminal.to_owned();
            self.close_diff(&terminal, window, cx);
            return;
        }
        if let Some(task) = browser_target(address) {
            let task = task.to_owned();
            self.close_browser_pane(&task, window, cx);
            return;
        }
        let before = self.before_change();
        let runs = self.workspace.runs(address);
        if self.workspace.close_child(address) {
            self.after_change(before, window, cx);
            if runs {
                self.kill(address, cx);
            }
            return;
        }
        self.kill(address, cx);
    }

    /// Brings a child in front: off its task's shelf beside its parent, its task selected and
    /// its pane focused.
    pub fn show_child(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select_with(window, cx, |ws| ws.focus(address));
    }

    /// Asks the core to kill a terminal; its pane goes on `finished`.
    fn kill(&self, address: &str, cx: &mut Context<Self>) {
        let address = address.to_owned();
        let client = self.client.clone();
        cx.background_spawn(async move {
            let _ = client.kill(&address).await;
        })
        .detach();
    }

    fn select_with(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        select: impl FnOnce(&mut Workspace),
    ) {
        let before = self.before_change();
        select(&mut self.workspace);
        self.after_change(before, window, cx);
    }

    fn select_index(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select_with(window, cx, |ws| ws.select_index(i));
    }

    /// Selects a task from its sidebar row; one with a pane waiting for the user brings that
    /// pane in front.
    pub fn select_tab(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = crate::sections::waiting_in(&self.workspace, id);
        self.select_with(window, cx, |ws| match waiting {
            Some(leaf) => ws.focus(&leaf),
            None => ws.select(id),
        });
    }

    pub fn select_address(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select_with(window, cx, |ws| ws.focus(address));
    }

    /// A pane bar's fill button: `leaf` takes the whole task, or gives the room back.
    pub(crate) fn fill_leaf(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.motion.arm(Arm::SHELF);
        self.select_with(window, cx, |ws| {
            ws.focus(leaf);
            if ws.focused_leaf() == Some(leaf) {
                ws.toggle_zoom();
            }
        });
    }

    /// A pane bar's minimize button: `leaf` goes to its task's shelf, unless it is the last
    /// pane in the tree.
    pub fn minimize_leaf(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.motion.arm(Arm::SHELF);
        self.select_with(window, cx, |ws| {
            ws.focus(leaf);
            if ws.focused_leaf() == Some(leaf) {
                ws.minimize_focused();
            }
        });
    }

    /// `cmd-shift-m`: the focused pane goes to the shelf, as its bar's minimize button does.
    fn minimize_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(leaf) = self.workspace.focused_leaf().map(str::to_owned) {
            self.minimize_leaf(&leaf, window, cx);
        }
    }

    /// A shelf chip, clicked or `cmd-alt-<i + 1>`: its pane comes back, focused.
    pub fn restore_chip(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.motion.arm(Arm::SHELF);
        self.select_with(window, cx, |ws| {
            ws.restore(i);
        });
    }

    /// A pane bar's close button: `cmd-w` on `leaf`.
    pub fn close_from_bar(&mut self, leaf: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Closing a browser pane keeps its browser, on the shelf; the last pane in the tree
        // has no shelf to go to, and asks to end the browser.
        if browser_target(leaf).is_some() {
            let before = self.before_change();
            let shelved = self.workspace.minimize_leaf(leaf);
            self.after_change(before, window, cx);
            if shelved {
                return;
            }
        }
        self.select_address(leaf, window, cx);
        // Never another pane than the one whose button was clicked.
        if self.workspace.focused_leaf() == Some(leaf) {
            self.close_focused(window, cx);
        }
    }

    /// The shelf chip under the mouse, or none.
    pub(crate) fn hover_chip(&mut self, leaf: &str, hovered: bool) {
        if hovered {
            self.hovered_chip = Some(leaf.to_owned());
        } else if self.hovered_chip.as_deref() == Some(leaf) {
            self.hovered_chip = None;
        }
    }

    /// A diff bar's file arrows: the next or the previous file of the diff pane `leaf`.
    pub(crate) fn step_diff_file(&mut self, leaf: &str, forward: bool, cx: &mut Context<Self>) {
        if let Some(view) = diff_target(leaf).and_then(|t| self.diffs.get(t)) {
            view.update(cx, |view, cx| view.step_file(forward, cx));
        }
    }
}

/// Follows the core's events on `client`; the end of the stream means the core went away.
fn subscribe(
    client: &Client,
    generation: u64,
    window: &mut Window,
    cx: &mut Context<WorkspaceWindow>,
) {
    let events = client.clone();
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(mut stream) = events.subscribe(SubscribeFilter::default()).await {
            while let Some(event) = stream.events.next().await {
                let alive = this.update_in(cx, |w, window, cx| {
                    w.on_event(generation, &event, window, cx)
                });
                if alive.is_err() {
                    return;
                }
            }
        }
        let _ = this.update_in(cx, |w, window, cx| w.core_lost(generation, window, cx));
    })
    .detach();
}

/// The program's side of a view, over an attach stream: output forwarded, input written back.
fn term_io(mut stream: Stream, cx: &mut Context<WorkspaceWindow>) -> TermIo {
    let (tx, rx) = mpsc::unbounded();
    let mut events = std::mem::replace(&mut stream.output, mpsc::unbounded().1);
    cx.background_spawn(async move {
        while let Some(event) = events.next().await {
            match event {
                StreamEvent::Data(bytes) => {
                    if tx.unbounded_send(bytes).is_err() {
                        break;
                    }
                }
                StreamEvent::Closed(_) => break,
            }
        }
    })
    .detach();
    let input = Box::new(move |input: TermInput| match input {
        TermInput::Data(bytes) => stream.write(&bytes),
        TermInput::Automatic(bytes) => stream.write_automatic(&bytes),
        TermInput::Resize { cols, rows } => stream.resize(cols, rows),
        TermInput::Consumed(n) => stream.credit(n),
        TermInput::Focus(focused) => stream.focus(focused),
    });
    TermIo { output: rx, input }
}

impl Focusable for WorkspaceWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Tells the window when the app can be seen or not, on macOS's occlusion changes; the watch
/// ends with the window, and the task with it.
#[cfg(target_os = "macos")]
fn watch_app_seen(cx: &mut Context<WorkspaceWindow>) -> Option<crate::macos::OcclusionWatch> {
    let (changes, received) = smol::channel::unbounded();
    let watch = crate::macos::OcclusionWatch::new(move |seen| {
        let _ = changes.try_send(seen);
    })?;
    cx.spawn(async move |this, cx| {
        while let Ok(seen) = received.recv().await {
            if this.update(cx, |w, cx| w.set_app_seen(seen, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
    Some(watch)
}

impl Render for WorkspaceWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::Instant::now();
        self.frame_time = now;
        // A drag that ended anywhere but on the panes leaves no preview behind.
        if !cx.has_active_drag() {
            self.drop = None;
            self.drag_source = None;
        }
        let c = theme::current(cx);
        self.viewport = viewport_width(window);
        let sidebar_width = self.sidebar_width();
        self.center = center_of(window, sidebar_width);
        // A held paste belongs to the terminal in front: another tab or a closed pane drops it.
        if let Some((view, _)) = &self.confirm
            && self.selected_view() != Some(view)
        {
            self.confirm = None;
        }
        self.update_browser_visibility(cx);
        let area = self.center_area();
        // Drawn at the sliding width; the terminals take the final one from the start.
        let drawn_width = self.slide.draw(sidebar_width, now);
        let drawn = {
            let center = center_of(window, drawn_width);
            Rect {
                w: f32::from(center.width) + theme::GAP,
                ..area
            }
        };
        let arm = self.motion.take_arm();
        // Out of `self` while the body borrows the window to draw.
        let mut motion = std::mem::take(&mut self.motion);
        let body = match self.workspace.selected_tab() {
            Some(tab) => {
                let frame = panes::Frame {
                    drawn,
                    last: area,
                    arm,
                    now,
                    motion: &mut motion,
                };
                panes::body(self, tab, frame, &c, cx)
            }
            None => div()
                .id("panes")
                .flex_1()
                .bg(c.card)
                .rounded(px(theme::PANE_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.muted)
                .child("Press ⌘T to open a terminal")
                .into_any_element(),
        };
        self.motion = motion;
        // Frames are asked for only while something moves: an idle window draws none.
        self.folds
            .retain(|_, (_, at)| now.saturating_duration_since(*at) < Arm::FOLD.dur);
        let folding = !self.folds.is_empty();
        if self.motion.running(now) || self.slide.running(now) || folding {
            window.request_animation_frame();
        }
        let center = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(theme::GAP))
            .child(crate::topbar::top_bar(self, &c, cx))
            .child(body);
        let palette_open = self.palette.is_some();
        if palette_open && !self.palette_was {
            self.palette_opened += 1;
        }
        self.palette_was = palette_open;
        let notice = self
            .notice(cx)
            .map(|text| (text, self.reconnecting.is_none()));
        self.update_badge();
        self.update_awake();
        self.update_clock(window.is_window_active(), cx);
        div()
            .id("workspace")
            .track_focus(&self.focus)
            .key_context("Workspace")
            .on_action(cx.listener(|w, _: &NewTab, window, cx| w.run_shell(None, window, cx)))
            .on_action(
                cx.listener(|w, _: &SplitRight, window, cx| {
                    w.run_shell(Some(Dir::Row), window, cx)
                }),
            )
            .on_action(cx.listener(|w, _: &SplitDown, window, cx| {
                w.run_shell(Some(Dir::Column), window, cx)
            }))
            .on_action(cx.listener(Self::close_pane))
            .on_action(cx.listener(Self::close_tab))
            .on_action(
                cx.listener(|w, _: &FocusLeft, window, cx| {
                    w.focus_dir(Direction::Left, window, cx)
                }),
            )
            .on_action(
                cx.listener(|w, _: &FocusDown, window, cx| {
                    w.focus_dir(Direction::Down, window, cx)
                }),
            )
            .on_action(
                cx.listener(|w, _: &FocusUp, window, cx| w.focus_dir(Direction::Up, window, cx)),
            )
            .on_action(cx.listener(|w, _: &FocusRight, window, cx| {
                w.focus_dir(Direction::Right, window, cx)
            }))
            .on_action(
                cx.listener(|w, _: &ResizeLeft, window, cx| w.resize(Direction::Left, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeDown, window, cx| w.resize(Direction::Down, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeUp, window, cx| w.resize(Direction::Up, window, cx)),
            )
            .on_action(
                cx.listener(|w, _: &ResizeRight, window, cx| {
                    w.resize(Direction::Right, window, cx)
                }),
            )
            .on_action(cx.listener(|w, _: &MovePaneLeft, window, cx| {
                w.move_pane(Direction::Left, window, cx)
            }))
            .on_action(cx.listener(|w, _: &MovePaneDown, window, cx| {
                w.move_pane(Direction::Down, window, cx)
            }))
            .on_action(
                cx.listener(|w, _: &MovePaneUp, window, cx| w.move_pane(Direction::Up, window, cx)),
            )
            .on_action(cx.listener(|w, _: &MovePaneRight, window, cx| {
                w.move_pane(Direction::Right, window, cx)
            }))
            .on_action(cx.listener(|w, _: &ToggleControl, _, cx| {
                let task = w.workspace.selected_tab().map(|tab| tab.key.clone());
                // Without a live browser in the selected task, the key is free for others.
                if !task.is_some_and(|task| w.toggle_browser_control(&task, cx)) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|w, _: &Zoom, window, cx| {
                w.select_with(window, cx, Workspace::toggle_zoom)
            }))
            .capture_key_down(cx.listener(Self::prefix_key))
            .on_action(cx.listener(|w, text: &SendText, _, cx| w.send_text(&text.0, cx)))
            .on_action(cx.listener(|w, _: &CopyMode, _, cx| {
                if let Some(view) = w.selected_view().cloned() {
                    view.update(cx, |view, cx| view.enter_copy_mode(cx));
                }
            }))
            .on_action(cx.listener(|w, _: &Search, _, cx| {
                if let Some(view) = w.selected_view().cloned() {
                    view.update(cx, |view, cx| view.open_search(cx));
                }
            }))
            .on_action(
                cx.listener(|w, goto: &GotoTab, window, cx| w.select_index(goto.0, window, cx)),
            )
            .on_action(cx.listener(|w, _: &Palette, _, cx| w.open_palette(cx)))
            .on_action(cx.listener(|w, _: &AddPane, _, cx| w.open_add_palette(cx)))
            .on_action(
                cx.listener(|w, _: &MinimizePane, window, cx| w.minimize_focused(window, cx)),
            )
            .on_action(cx.listener(|w, restore: &RestorePane, window, cx| {
                w.restore_chip(restore.0, window, cx)
            }))
            .on_action(cx.listener(|w, _: &NextWaiting, window, cx| {
                if let Some(leaf) = crate::sections::next_waiting(&w.workspace) {
                    w.select_with(window, cx, |ws| ws.focus(&leaf));
                }
            }))
            .on_action(cx.listener(|w, _: &ShowDiff, window, cx| w.show_focused_diff(window, cx)))
            .on_action(cx.listener(|w, _: &diff::Comment, _, cx| w.open_comment(cx)))
            .on_action(cx.listener(|w, _: &diff::Send, _, cx| w.send_focused(cx)))
            .on_action(cx.listener(|w, _: &diff::OpenMr, _, cx| w.open_mr_focused(cx)))
            .on_action(
                cx.listener(|w, _: &diff::Close, window, cx| w.close_focused_diff(window, cx)),
            )
            .on_action(cx.listener(|w, _: &KeepAwake, window, cx| w.cycle_awake(window, cx)))
            .on_action(cx.listener(|w, _: &ToggleSidebar, _, cx| w.toggle_sidebar(cx)))
            .on_action(cx.listener(|w, _: &Quit, _, cx| w.request_quit(cx)))
            .on_action(cx.listener(|_, _: &OpenConfig, _, cx| open_config(cx)))
            .on_action(cx.listener(|_, _: &OpenKeymap, _, cx| open_keymap(cx)))
            .on_mouse_move(cx.listener(|w, e: &MouseMoveEvent, window, cx| {
                w.drag_to(e.position, e.dragging(), window, cx);
                w.sidebar_drag_to(e.position, e.dragging(), window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|w, _, _, cx| {
                    w.end_drag();
                    w.end_sidebar_drag(cx);
                }),
            )
            .on_action(cx.listener(|w, _: &NextTab, window, cx| {
                w.select_with(window, cx, Workspace::select_next)
            }))
            .on_action(cx.listener(|w, _: &PrevTab, window, cx| {
                w.select_with(window, cx, Workspace::select_prev)
            }))
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(theme::backdrop(&c))
            .text_color(c.text)
            // Collapsed, the sidebar is not drawn and the main area takes its left padding.
            .when(drawn_width > 0., |root| {
                let browsers = self.browser_marks();
                root.child(sidebar::sidebar(
                    sidebar::SidebarInput {
                        workspace: &self.workspace,
                        open: &self.workspace.sidebar,
                        notice,
                        keymap: &self.keymap,
                        width: if sidebar_width > 0. {
                            sidebar_width
                        } else {
                            shown_width(&opened(&self.workspace.sidebar), self.viewport)
                        },
                        drawn: drawn_width,
                        motion: sidebar::SidebarMotion {
                            folds: &self.folds,
                            now,
                            rows: self.row_bounds.clone(),
                        },
                        browsers: &browsers,
                    },
                    cx,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .pl(px((theme::MAIN_PAD - drawn_width).max(0.)))
                    .pt(px(theme::MAIN_PAD))
                    .pr(px(theme::MAIN_PAD))
                    .pb(px(theme::MAIN_PAD))
                    .child(center),
            )
            // Over the main area, so the half of it right of the edge still takes the press.
            .when(sidebar_width > 0., |root| {
                root.child(sidebar::handle(
                    sidebar_width,
                    self.sidebar_drag.is_some(),
                    &c,
                    cx,
                ))
            })
            .children(
                self.sidebar_drag
                    .map(|drag| sidebar::width_chip(drag.to, drag.pointer, &c)),
            )
            .children(self.prefix_chip().map(|chip| {
                let hints = self
                    .hints_shown
                    .then(|| self.prefix.as_ref().map(crate::hints::hints))
                    .flatten();
                crate::hints::corner(chip, hints, &c)
            }))
            .children(self.banner.as_ref().map(|b| diff::mr::banner(b, &c, cx)))
            .children(self.palette.as_ref().map(|p| {
                let around = palette::Around {
                    workspace: &self.workspace,
                    keymap: &self.keymap,
                    home: &self.settings.home,
                };
                palette::overlay(p, &around, self.palette_opened, &c, cx)
            }))
            .children(
                self.confirm
                    .as_ref()
                    .map(|(_, text)| paste_dialog(text, &c, cx)),
            )
            .children(
                self.quit_confirm
                    .map(|(busy, unsent)| quit_dialog(busy, unsent, &c, cx)),
            )
            .children(self.send_confirm.as_ref().map(|_| send_dialog(&c, cx)))
            .children(
                self.close_confirm
                    .as_ref()
                    .map(|(held, question)| discard_dialog(question, held.accept_label(), &c, cx)),
            )
            .children(
                self.mr_offer
                    .as_ref()
                    .map(|offer| diff::mr::offer_dialog(offer, &c, cx)),
            )
    }
}

/// Opens `settings.json` in the default editor, created first when missing.
fn open_config(cx: &mut App) {
    open_config_file(
        cx,
        sh1ft_config::Sources::settings,
        sh1ft_config::STARTER_SETTINGS,
    );
}

/// Opens `keymap.json` in the default editor, created first when missing.
fn open_keymap(cx: &mut App) {
    open_config_file(
        cx,
        sh1ft_config::Sources::keymap,
        sh1ft_config::STARTER_KEYMAP,
    );
}

/// Writes the schemas the file points to, creates the file with `starter` when missing, then
/// opens it.
fn open_config_file(cx: &mut App, file: fn(&sh1ft_config::Sources) -> PathBuf, starter: &str) {
    let sources = cx
        .try_global::<ConfigState>()
        .map_or_else(crate::appearance::sources_from_env, |s| s.sources.clone());
    let path = file(&sources);
    let _ = sh1ft_config::schema::write(&sources.schemas());
    if palette::ensure_config_file(&path, starter).is_ok() {
        cx.open_url(&palette::file_url(&path));
    }
}

/// The terminal options from the config, the defaults without one.
fn view_options(cx: &App) -> ViewOptions {
    let config = cx.try_global::<ConfigState>().map(|state| &state.config);
    let defaults = sh1ft_config::Config::default();
    let config = config.unwrap_or(&defaults);
    ViewOptions {
        copy_on_select: config.copy_on_select != sh1ft_config::CopyOnSelect::Off,
        clipboard_write: config.clipboard_write,
        paste_protection: config.paste_protection,
    }
}

/// A new shell's environment, and the token issued for it once the API is set up.
fn new_shell_env(cx: &App) -> (BTreeMap<String, String>, Option<Issued>) {
    crate::api::shell_env::new_shell(cx.try_global::<ShellEnv>(), cx.try_global::<ApiTokens>())
}

/// Runs `request`; binds its token to the new terminal, in the family of the token `family`
/// when given, or drops it if the run failed.
async fn run_with_token(
    client: &Client,
    request: RunRequest,
    issued: Option<Issued>,
    family: Option<String>,
) -> Result<sh1ft_hc::TerminalInfo, HcError> {
    let result = client.run(request).await;
    if let Some(issued) = issued {
        match &result {
            // Unsaved, the binding still holds for this run.
            Ok(info) => {
                let _ = issued.bind(&info.address, family.as_deref());
            }
            Err(_) => issued.discard(),
        }
    }
    result
}

/// The longest the quit waits for the local API's work in flight.
const API_SETTLE: Duration = Duration::from_secs(10);

/// Waits for the local API's work in flight (a diff, a push) before the terminals stop: at most
/// [`API_SETTLE`], or [`MR_DEADLINE`] while a merge request is at work (`mr_jobs`, counted by
/// the handler, so the owner's own `m` is waited on even when the socket could not be served).
///
/// `on_mr_seen` runs once, the first time a merge request is seen at work, for the window to say
/// why the quit waits.
pub async fn api_work_settled(
    server: Option<std::sync::Arc<ServerHandle>>,
    mr_jobs: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    mut on_mr_seen: impl FnMut(),
) {
    let start = std::time::Instant::now();
    let mut seen = false;
    loop {
        let mrs = mr_jobs
            .as_ref()
            .map_or(0, |n| n.load(std::sync::atomic::Ordering::SeqCst));
        if mrs > 0 && !seen {
            seen = true;
            on_mr_seen();
        }
        let requests = server.as_ref().map_or(0, |s| s.in_flight());
        let deadline = if mrs > 0 { MR_DEADLINE } else { API_SETTLE };
        if mrs + requests == 0 || start.elapsed() >= deadline {
            return;
        }
        smol::Timer::after(SETTLE_POLL).await;
    }
}

/// How often the quit looks at the local API's work.
const SETTLE_POLL: Duration = Duration::from_millis(20);

/// What the window says while the quit waits for a merge request's push.
pub const MR_WAIT_NOTICE: &str = "Waiting for the merge request push to finish…";

/// What the quit asks while `busy` agents work and `unsent` review comments wait: each
/// non-zero count gives a reason. `request_quit` asks only when one of them is non-zero.
pub fn quit_question(busy: usize, unsent: usize) -> String {
    let agents = match busy {
        0 => None,
        1 => Some("1 agent is still working".to_owned()),
        n => Some(format!("{n} agents are still working")),
    };
    let comments = match unsent {
        0 => None,
        1 => Some("1 unsent comment will be discarded".to_owned()),
        n => Some(format!("{n} unsent comments will be discarded")),
    };
    let reasons: Vec<String> = [agents, comments].into_iter().flatten().collect();
    format!("{}. Quit anyway?", reasons.join(" and "))
}

/// Lines of a held paste shown in its dialog.
const PREVIEW_LINES: usize = 5;

/// One of a dialog's two answers; the primary one is the accent.
pub(crate) fn dialog_button(
    c: &theme::Chrome,
    id: &'static str,
    label: &'static str,
    primary: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .px(px(10.))
        .py(px(4.))
        .rounded(px(theme::CHIP_RADIUS))
        .text_size(px(theme::TEXT_BODY))
        .when(primary, |b| b.bg(c.accent).text_color(theme::on_accent(c)))
        .when(!primary, |b| b.bg(c.hover).text_color(c.text))
        .cursor_pointer()
        .child(label)
}

/// A modal question over the window: `content`, then the answers on the right.
pub(crate) fn dialog(
    c: &theme::Chrome,
    content: Div,
    cancel: impl IntoElement,
    accept: impl IntoElement,
) -> Div {
    let backdrop = gpui::hsla(0., 0., 0., 0.25);
    div()
        .absolute()
        .inset_0()
        // Modal: no click reaches the panes behind.
        .occlude()
        .bg(backdrop)
        .flex()
        .items_center()
        .justify_center()
        .child(
            theme::overlay(c)
                .w(px(440.))
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(content)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.))
                        .child(cancel)
                        .child(accept),
                ),
        )
}

/// The question before quitting while agents work or comments are unsent: Quit or Cancel.
fn quit_dialog(
    busy: usize,
    unsent: usize,
    c: &theme::Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Div {
    let content = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child(quit_question(busy, unsent)),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child("Quitting stops every terminal."),
        );
    dialog(
        c,
        content,
        dialog_button(c, "quit-cancel", "Cancel  ⎋", false)
            .on_click(cx.listener(|w, _, window, cx| w.answer_quit(false, window, cx))),
        dialog_button(c, "quit-accept", "Quit  ⏎", true)
            .on_click(cx.listener(|w, _, window, cx| w.answer_quit(true, window, cx))),
    )
}

/// What the diff pane asks before sending to an agent at work.
pub const SEND_QUESTION: &str = "The agent is working. Send anyway?";

/// The question before sending comments to a working agent: Send or Cancel.
fn send_dialog(c: &theme::Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let content = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child(SEND_QUESTION),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child("The comments are pasted once its turn ends, or after a quiet moment."),
        );
    dialog(
        c,
        content,
        dialog_button(c, "send-cancel", "Cancel  ⎋", false)
            .on_click(cx.listener(|w, _, window, cx| w.answer_send(false, window, cx))),
        dialog_button(c, "send-accept", "Send  ⏎", true)
            .on_click(cx.listener(|w, _, window, cx| w.answer_send(true, window, cx))),
    )
}

/// The question before a close drops something (unsent comments, a running child): `accept`
/// (Discard, Stop) or Cancel.
fn discard_dialog(
    question: &str,
    accept: &'static str,
    c: &theme::Chrome,
    cx: &mut Context<WorkspaceWindow>,
) -> Div {
    let content = div()
        .text_size(px(theme::TEXT_BODY))
        .text_color(c.text)
        .child(question.to_owned());
    dialog(
        c,
        content,
        dialog_button(c, "discard-cancel", "Cancel  ⎋", false)
            .on_click(cx.listener(|w, _, window, cx| w.answer_close(false, window, cx))),
        dialog_button(c, "discard-accept", accept, true)
            .on_click(cx.listener(|w, _, window, cx| w.answer_close(true, window, cx))),
    )
}

/// What the diff pane's header says when the core refused the comments; they stay.
pub fn send_refusal(error: &HcError) -> String {
    match error {
        HcError::Rpc { kind, .. } if kind == "blocked" => {
            "Not sent: the agent waits for an answer (blocked). Comments kept.".to_owned()
        }
        HcError::Rpc { kind, .. } if kind == "finished" || kind == "not_found" => {
            "Not sent: the terminal is gone. Comments kept.".to_owned()
        }
        other => format!("Not sent ({other}). Comments kept."),
    }
}

/// The question over a risky paste: what it holds, Paste or Cancel.
fn paste_dialog(text: &str, c: &theme::Chrome, cx: &mut Context<WorkspaceWindow>) -> Div {
    let lines = text.lines().count().max(1);
    let mut preview: Vec<String> = text
        .lines()
        .take(PREVIEW_LINES)
        .map(str::to_owned)
        .collect();
    if lines > PREVIEW_LINES {
        preview.push(format!("… {} more", lines - PREVIEW_LINES));
    }
    let content = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(theme::TEXT_BODY))
                .text_color(c.text)
                .child(format!("Paste {lines} lines?")),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .child("The program did not ask for bracketed paste: each line runs as if typed."),
        )
        .child(
            div()
                .p(px(8.))
                .rounded(px(theme::CHIP_RADIUS))
                .bg(c.window)
                .text_size(px(theme::TEXT_XS))
                .text_color(c.muted)
                .flex()
                .flex_col()
                .children(preview.into_iter().map(|line| {
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(line)
                })),
        );
    dialog(
        c,
        content,
        dialog_button(c, "paste-cancel", "Cancel  ⎋", false)
            .on_click(cx.listener(|w, _, window, cx| w.answer_paste(false, window, cx))),
        dialog_button(c, "paste-accept", "Paste  ⏎", true)
            .on_click(cx.listener(|w, _, window, cx| w.answer_paste(true, window, cx))),
    )
}
