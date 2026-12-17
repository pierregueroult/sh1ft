//! The window's side of the launcher: loading its branches and merge requests while it is open,
//! and running the entries that are not plain commands (a branch, a scoped task's action, the
//! start row).

use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt;
use gpui::{AppContext, Context, Window};

use super::{CloseTab, WorkspaceWindow};
use crate::api::mr::ForgeTokens;
use crate::diff::mr::Banner;
use crate::palette::sources::{
    self, BranchOutcome, BranchRef, ForgeLookup, Lookup, MR_TIMEOUT, MrCache, MrLookup,
};
use crate::palette::{Agent, Mode, Palette, Shown, TaskAction};
use crate::recipe::{Launch, Recipe};
use crate::sections::{agent_pane, focused_terminal};

impl WorkspaceWindow {
    /// The launcher, while it is open.
    fn launcher_mut(&mut self) -> Option<&mut Palette> {
        match self.palette.as_mut() {
            Some(Shown::Commands(p)) if p.mode == Mode::Commands => Some(p),
            _ => None,
        }
    }

    /// Fills the launcher just opened: the open tasks' local branches, listed off the UI thread
    /// once; the merge requests of their branches, from the session's cache, else looked up
    /// off the UI thread and added as they come. Both stop when the launcher closes.
    pub(super) fn load_palette_sources(&mut self, cx: &mut Context<Self>) {
        let checkouts = sources::checkouts(&self.workspace);
        let listed = checkouts.clone();
        let branches = cx.background_spawn(async move { sources::load_branches(&listed) });
        let mut loads = vec![cx.spawn(async move |this, cx| {
            let entries = branches.await;
            let _ = this.update(cx, |w, cx| {
                if let Some(p) = w.launcher_mut() {
                    p.set_branches(entries);
                    cx.notify();
                }
            });
        })];
        let mut ask = Vec::new();
        let mut known = Vec::new();
        let cache = cx.default_global::<MrCache>();
        for branch in sources::mr_branches(&checkouts) {
            match cache.0.get(&branch) {
                Some(Some(entry)) => known.push(entry.clone()),
                Some(None) => {}
                None => ask.push(branch),
            }
        }
        if let Some(p) = self.launcher_mut() {
            for entry in known {
                p.add_merge_request(entry);
            }
        }
        let store = cx.try_global::<ForgeTokens>().map(|t| t.0.clone());
        if let Some(store) = store.filter(|_| !ask.is_empty()) {
            loads.push(cx.spawn(async move |this, cx| {
                // The store's hosts: an attributes-only query, never a secret, still off the UI
                // thread.
                let lookup = cx
                    .background_spawn(async move { ForgeLookup::new(store) })
                    .await;
                if !lookup.has_hosts() {
                    return;
                }
                let lookup: Arc<dyn MrLookup> = Arc::new(lookup);
                let mut answers =
                    sources::find_merge_requests(lookup, ask, MR_TIMEOUT, sources::lookup_slots());
                while let Some((branch, found)) = answers.next().await {
                    let open = this
                        .update(cx, |w, cx| w.mr_found(branch, found, cx))
                        .unwrap_or(false);
                    if !open {
                        break;
                    }
                }
            }));
        }
        self.palette_loads = loads;
    }

    /// Keeps a lookup's answer for the session, and lists a merge request found; false once the
    /// launcher is closed (the rest is not waited for).
    fn mr_found(&mut self, branch: BranchRef, found: Lookup, cx: &mut Context<Self>) -> bool {
        let cache = &mut cx.default_global::<MrCache>().0;
        match &found {
            Lookup::Found(entry) => {
                cache.insert(branch, Some(entry.clone()));
            }
            Lookup::NoMr => {
                cache.insert(branch, None);
            }
            Lookup::Unknown => {}
        }
        let Some(p) = self.launcher_mut() else {
            return false;
        };
        if let Lookup::Found(entry) = found {
            p.add_merge_request(entry);
            cx.notify();
        }
        true
    }

    /// A branch chosen: the open task already on it, else a shell task in the repository's
    /// main checkout, switched to the branch first unless an open task uses that checkout. Git
    /// runs off the UI thread; what went wrong shows in the window's notice.
    pub(super) fn run_branch(
        &mut self,
        name: String,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let checkouts = sources::checkouts(&self.workspace);
        let unsure = sources::unsure(&self.workspace);
        let plan =
            cx.background_spawn(
                async move { sources::plan_branch(&name, &root, &checkouts, &unsure) },
            );
        cx.spawn_in(window, async move |this, cx| {
            let outcome = plan.await;
            let _ = this.update_in(cx, |w, window, cx| match outcome {
                BranchOutcome::Focus(id) => w.select_tab(id, window, cx),
                BranchOutcome::Shell { root, note } => {
                    w.start(
                        None,
                        Recipe {
                            argv: vec![],
                            cwd: root,
                            launch: Launch::Script,
                        },
                        window,
                        cx,
                    );
                    if let Some(note) = note {
                        w.show_banner(Banner::note(note), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// One of a scoped task's actions, on the terminal its row speaks for: its agent, else its
    /// focused terminal.
    pub(super) fn run_task_action(
        &mut self,
        task: u64,
        action: TaskAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.workspace.tabs.iter().find(|t| t.id == task) else {
            return;
        };
        let agent = agent_pane(&self.workspace, tab).map(|p| p.address.clone());
        let terminal = agent
            .clone()
            .or_else(|| focused_terminal(&self.workspace, tab).map(|p| p.address.clone()));
        match action {
            // As the sidebar's "diff".
            TaskAction::ReviewDiff => {
                if let Some(terminal) = terminal {
                    self.show_diff_of(&terminal, window, cx);
                }
            }
            // The merge request opens from its diff pane, which says how it went.
            TaskAction::OpenMr => {
                if let Some(terminal) = terminal {
                    self.show_diff_of(&terminal, window, cx);
                    self.open_mr_of(terminal, cx);
                }
            }
            TaskAction::ReplyToAgent => match agent {
                Some(agent) => self.select_address(&agent, window, cx),
                None => self.select_tab(task, window, cx),
            },
            TaskAction::Shelve => {
                self.select_with(window, cx, |ws| ws.select(task));
                self.minimize_focused(window, cx);
            }
            TaskAction::Close => {
                self.select_with(window, cx, |ws| ws.select(task));
                self.close_tab(&CloseTab, window, cx);
            }
        }
    }

    /// The start row: a new task in `cwd` running `agent` with the query (a shell without
    /// one), focused once it exists. A query the agent could read as an option is refused in
    /// the window's notice.
    pub(super) fn run_start_task(
        &mut self,
        agent: Option<&Agent>,
        query: &str,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match sources::start_task_recipe(agent, query, cwd, &sources::session_path(cx)) {
            Ok(recipe) => self.start(None, recipe, window, cx),
            Err(refused) => self.show_banner(Banner::note(refused), cx),
        }
    }
}
