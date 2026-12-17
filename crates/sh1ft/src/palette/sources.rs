//! What the launcher lists beyond the workspace, and how its start row runs: the agents on the
//! login shell's `PATH`, the local branches of the open tasks' repositories, the merge requests
//! the forge finds for their branches. Everything that touches the disk, git or the network
//! runs off the UI thread; this module only says what to run.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures::future::{self, Either};
use futures::{Stream, StreamExt};
use sh1ft_forge::{GitLab, TokenStore, parse_remote};
use sh1ft_git::{PROTECTED_BRANCHES, Task};
use smol::lock::Semaphore;

use super::{AGENTS, Agent, Entry, MAX_BRANCHES, folder_name};
use crate::recipe::{Launch, Recipe};
use crate::sections::task_sections;
use crate::workspace::Workspace;

/// The [`AGENTS`] with an executable file in a folder of `path_var` (a `PATH` value), in their
/// order. Absolute folders only: a relative one would resolve against the app's working folder.
pub fn agents_on_path(path_var: &str) -> Vec<Agent> {
    AGENTS
        .into_iter()
        .filter(|agent| resolve_on_path(agent.command, path_var).is_some())
        .collect()
}

/// The login shell's `PATH` ([`crate::api::shell_env::ShellEnv`]), else the app's own until it
/// is known.
pub(crate) fn session_path(cx: &gpui::App) -> String {
    match cx.try_global::<crate::api::shell_env::ShellEnv>() {
        Some(env) => env.path.clone(),
        None => std::env::var_os("PATH")
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

/// The agents found on the login shell's `PATH`, with the `PATH` they were looked up in.
struct SessionAgents {
    path: String,
    agents: Vec<Agent>,
}

impl gpui::Global for SessionAgents {}

/// The agents the start row offers. Looked up once per session in the login shell's `PATH`
/// ([`crate::api::shell_env::ShellEnv`]) and kept; until that `PATH` is known, in the app's own,
/// once per opening (the caller asks once per opening).
pub(crate) fn session_agents(cx: &mut gpui::App) -> Vec<Agent> {
    let Some(path) = cx
        .try_global::<crate::api::shell_env::ShellEnv>()
        .map(|env| env.path.clone())
    else {
        let own = std::env::var_os("PATH").unwrap_or_default();
        return agents_on_path(&own.to_string_lossy());
    };
    if let Some(found) = cx.try_global::<SessionAgents>()
        && found.path == path
    {
        return found.agents.clone();
    }
    let agents = agents_on_path(&path);
    cx.set_global(SessionAgents {
        path,
        agents: agents.clone(),
    });
    agents
}

/// The agent the start row runs, by its command, as last chosen with `Tab`: kept for the
/// session, across openings.
#[derive(Default, Clone)]
pub struct AgentChoice(pub Rc<Cell<Option<&'static str>>>);

impl gpui::Global for AgentChoice {}

/// The session's [`AgentChoice`], shared with each palette that opens.
pub(crate) fn agent_choice(cx: &mut gpui::App) -> AgentChoice {
    cx.default_global::<AgentChoice>().clone()
}

/// Whether `agent` gets the query only when it cannot be read as an option. Each agent's
/// `--help` was read for this lot: neither `claude` (2.1.351) nor `codex` documents `--` as the
/// end of its options (both parsers honor it by convention), and `vibe` was not installed to
/// check. So every agent gets the guard on top of the `--`.
fn guards_leading_dash(_agent: &Agent) -> bool {
    true
}

/// The subcommands each agent's parser dispatches on even after `--` (commander matches its
/// operands against them), from the "Commands" section of the installed `--help`: `claude`
/// 2.1.351 (aliases included, and commander's implicit `help`) and `codex-cli` 0.174.0 (aliases
/// `e` and `a` included). `vibe`: none known.
fn subcommands(agent: &Agent) -> &'static [&'static str] {
    match agent.command {
        "claude" => &[
            "accept-program",
            "agents",
            "attach",
            "auth",
            "auto-mode",
            "doctor",
            "gateway",
            "help",
            "import",
            "install",
            "kill",
            "logs",
            "mcp",
            "plugin",
            "plugins",
            "purge",
            "respawn",
            "rm",
            "setup-token",
            "stop",
            "ultrareview",
            "update",
            "upgrade",
        ],
        "codex" => &[
            "a",
            "agents",
            "app",
            "app-server",
            "apply",
            "archive",
            "cloud",
            "completion",
            "debug",
            "delete",
            "doctor",
            "e",
            "exec",
            "exec-server",
            "features",
            "fork",
            "help",
            "login",
            "logout",
            "mcp",
            "migrate-nfs-db",
            "migrate-rollouts",
            "plugin",
            "queue",
            "remote-control",
            "resume",
            "review",
            "sandbox",
            "unarchive",
            "update",
        ],
        _ => &[],
    }
}

/// The first executable file called `command` in an absolute folder of `path_var` (a `PATH`
/// value), the way a shell would find it.
pub fn resolve_on_path(command: &str, path_var: &str) -> Option<PathBuf> {
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(command))
        .find(|file| is_executable(file))
}

fn is_executable(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The recipe the start row runs in `cwd`: `[agent, "--", query]` as [`Launch::Args`], the
/// login shell's environment applying but the argv never quoted into its script: the agent is
/// resolved on `path_var` (the login shell's `PATH`) to an absolute path, and the query is one
/// argument no shell ever parses. None (a shell)
/// without an agent. A query starting with `-` is refused for an agent [`guards_leading_dash`]
/// names, and a one-word query naming one of the agent's [`subcommands`] (case aside) for
/// every agent: the message says so.
pub fn start_task_recipe(
    agent: Option<&Agent>,
    query: &str,
    cwd: PathBuf,
    path_var: &str,
) -> Result<Recipe, String> {
    let Some(agent) = agent else {
        return Ok(Recipe {
            argv: vec![],
            cwd,
            launch: Launch::Script,
        });
    };
    let Some(program) = resolve_on_path(agent.command, path_var) else {
        return Err(format!(
            "{} is no longer on the login shell's PATH.",
            agent.name
        ));
    };
    let program = program.display().to_string();
    let query = query.trim();
    if query.is_empty() {
        return Ok(Recipe {
            argv: vec![program],
            cwd,
            launch: Launch::Args,
        });
    }
    if query.starts_with('-') && guards_leading_dash(agent) {
        return Err(format!(
            "A prompt starting with \"-\" is not passed to {}: reword it.",
            agent.name
        ));
    }
    if !query.contains(char::is_whitespace)
        && subcommands(agent)
            .iter()
            .any(|c| c.eq_ignore_ascii_case(query))
    {
        return Err(format!(
            "\"{query}\" is a {} command: describe the task in a sentence.",
            agent.name
        ));
    }
    Ok(Recipe {
        argv: vec![program, "--".to_owned(), query.to_owned()],
        cwd,
        launch: Launch::Args,
    })
}

/// A terminal of an open task inside a git checkout, as the workspace saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub task: u64,
    pub checkout: PathBuf,
    /// The git folder every worktree of the repository shares.
    pub repo: PathBuf,
    pub branch: Option<String>,
}

/// Every terminal of every open task that sits in a git checkout, tasks in sidebar order, one
/// per checkout and task. Read from the workspace alone: no disk, no git.
pub fn checkouts(ws: &Workspace) -> Vec<Checkout> {
    let mut seen = HashSet::new();
    task_sections(ws)
        .ordered()
        .filter_map(|id| ws.tabs.iter().find(|t| t.id == id))
        .flat_map(|tab| {
            tab.leaves()
                .into_iter()
                .filter_map(|leaf| ws.pane(leaf))
                .filter_map(|pane| pane.project.as_ref())
                .filter(|p| p.checkout != p.repo)
                .map(|p| Checkout {
                    task: tab.id,
                    checkout: p.checkout.clone(),
                    repo: p.repo.clone(),
                    branch: p.branch.clone(),
                })
                .collect::<Vec<_>>()
        })
        .filter(|c| seen.insert((c.task, c.checkout.clone())))
        .collect()
}

/// Where open tasks may be although no folder says so: a terminal whose folder is not known
/// yet (an agent that has not reported it) may sit in any checkout of its task's repositories,
/// or of any repository when the task shows none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unsure {
    /// The shared git folders of the tasks holding such a terminal.
    pub repos: Vec<PathBuf>,
    /// A task holding such a terminal shows no repository at all.
    pub anywhere: bool,
}

impl Unsure {
    fn covers(&self, common_dir: &Path) -> bool {
        self.anywhere || self.repos.iter().any(|r| r == common_dir)
    }
}

/// The [`Unsure`] places of the open tasks. Read from the workspace alone.
pub fn unsure(ws: &Workspace) -> Unsure {
    let mut out = Unsure::default();
    for tab in &ws.tabs {
        let panes: Vec<_> = tab
            .leaves()
            .into_iter()
            .filter_map(|l| ws.pane(l))
            .collect();
        if !panes.iter().any(|p| p.cwd.is_none()) {
            continue;
        }
        let repos: Vec<PathBuf> = panes
            .iter()
            .filter_map(|p| p.project.as_ref())
            .map(|p| p.repo.clone())
            .collect();
        out.anywhere |= repos.is_empty();
        out.repos.extend(repos);
    }
    out.repos.sort();
    out.repos.dedup();
    out
}

/// The repository's main checkout: the folder holding its shared `.git` folder. None for a
/// bare repository (its worktrees have no main checkout).
fn main_checkout(common_dir: &Path) -> Option<PathBuf> {
    (common_dir.file_name()? == ".git")
        .then(|| common_dir.parent().map(Path::to_path_buf))
        .flatten()
}

/// `path` with its links resolved, else as it is.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The local branches of each repository the checkouts are in, once per repository (the
/// shared git folder), at most [`MAX_BRANCHES`] in all. Each names its repository's main
/// checkout and the open task already on it. Blocking: runs git.
pub fn load_branches(checkouts: &[Checkout]) -> Vec<Entry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let on_branch: Vec<(PathBuf, &str, u64)> = checkouts
        .iter()
        .filter_map(|c| Some((real(&c.repo), c.branch.as_deref()?, c.task)))
        .collect();
    let mut checked = HashSet::new();
    for c in checkouts {
        if out.len() >= MAX_BRANCHES {
            break;
        }
        if !checked.insert(c.checkout.clone()) {
            continue;
        }
        let Ok(common_dir) = sh1ft_git::common_dir(&c.checkout) else {
            continue;
        };
        if !seen.insert(common_dir.clone()) {
            continue;
        }
        let Some(root) = main_checkout(&common_dir) else {
            continue;
        };
        let task = Task {
            root: root.clone(),
            common_dir: common_dir.clone(),
            branch: String::new(),
        };
        let Ok(names) = sh1ft_git::local_branches(&task) else {
            continue;
        };
        let project = folder_name(&root);
        for name in names.into_iter().take(MAX_BRANCHES - out.len()) {
            let task = on_branch
                .iter()
                .find(|(repo, branch, _)| *repo == common_dir && *branch == name)
                .map(|(_, _, task)| *task);
            out.push(Entry::Branch {
                root: root.clone(),
                name,
                project: project.clone(),
                task,
            });
        }
    }
    out
}

/// What choosing a branch does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchPlan {
    /// An open task's checkout is on it: that task.
    Focus(u64),
    /// No open task uses the main checkout: switch it, then a shell in it.
    Switch,
    /// An open task uses, or may use, the main checkout: a shell in it, not switched.
    ShellOnly,
}

/// What choosing the branch `name` of the repository whose shared git folder is `common_dir`
/// and main checkout `root` does, given the open tasks' checkouts and the [`Unsure`] places: a
/// task that may be in the main checkout counts as being there. Paths are compared as given:
/// [`plan_branch`] resolves them first.
pub fn branch_plan(
    name: &str,
    root: &Path,
    common_dir: &Path,
    checkouts: &[Checkout],
    unsure: &Unsure,
) -> BranchPlan {
    let same_repo = |c: &&Checkout| c.repo == common_dir;
    if let Some(c) = checkouts
        .iter()
        .filter(same_repo)
        .find(|c| c.branch.as_deref() == Some(name))
    {
        return BranchPlan::Focus(c.task);
    }
    if checkouts.iter().any(|c| c.checkout == root) || unsure.covers(common_dir) {
        return BranchPlan::ShellOnly;
    }
    BranchPlan::Switch
}

/// What came of choosing a branch, for the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchOutcome {
    Focus(u64),
    /// A shell in `root`, and what to say, if anything.
    Shell {
        root: PathBuf,
        note: Option<String>,
    },
}

/// Why the main checkout was left on its branch.
pub const NOT_SWITCHED: &str = "A task uses or may use this checkout: the branch was not switched";

/// Chooses the branch `name` of the main checkout `root`: [`branch_plan`] on resolved paths,
/// then the switch it asks for. Never stashes, discards or forces: a refused switch still
/// opens the shell, with git's message. Blocking: runs git.
pub fn plan_branch(
    name: &str,
    root: &Path,
    checkouts: &[Checkout],
    unsure: &Unsure,
) -> BranchOutcome {
    let root = real(root);
    let common_dir = sh1ft_git::common_dir(&root).unwrap_or_else(|_| root.join(".git"));
    let resolved: Vec<Checkout> = checkouts
        .iter()
        .map(|c| Checkout {
            checkout: real(&c.checkout),
            repo: real(&c.repo),
            ..c.clone()
        })
        .collect();
    let unsure = Unsure {
        repos: unsure.repos.iter().map(|r| real(r)).collect(),
        anywhere: unsure.anywhere,
    };
    let note = match branch_plan(name, &root, &common_dir, &resolved, &unsure) {
        BranchPlan::Focus(task) => return BranchOutcome::Focus(task),
        BranchPlan::ShellOnly => Some(format!("{NOT_SWITCHED} to {name}.")),
        BranchPlan::Switch => {
            let task = Task {
                root: root.clone(),
                common_dir,
                branch: String::new(),
            };
            sh1ft_git::switch_branch(&task, name)
                .err()
                .map(|e| one_line(&format!("{name} was not checked out: {e}")))
        }
    };
    BranchOutcome::Shell { root, note }
}

/// The most characters of git's message the notice shows.
const NOTE_MAX: usize = 300;

/// `text` on one line, its whitespace runs as single spaces, cut at [`NOTE_MAX`] characters.
fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(NOTE_MAX) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// Whether a merge request's URL may open: `https`, on the forge's own host exactly (its port
/// included), with no user part, space or control character.
pub fn mr_url_opens(url: &str, host: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
        && authority.eq_ignore_ascii_case(host)
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A branch of an open task, whose merge request is looked up.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BranchRef {
    pub checkout: PathBuf,
    pub branch: String,
}

/// The branches to look a merge request up for: each open task's checkout and branch, once,
/// `main` and `master` aside.
pub fn mr_branches(checkouts: &[Checkout]) -> Vec<BranchRef> {
    let mut seen = HashSet::new();
    checkouts
        .iter()
        .filter_map(|c| {
            Some(BranchRef {
                checkout: c.checkout.clone(),
                branch: c.branch.clone()?,
            })
        })
        .filter(|b| !PROTECTED_BRANCHES.contains(&b.branch.as_str()))
        .filter(|b| seen.insert(b.clone()))
        .collect()
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    /// A merge request, as its palette entry.
    Found(Entry),
    /// Definitely none: kept for the session.
    NoMr,
    /// Not known now (no token, no network, timed out): asked again at the next opening.
    Unknown,
}

/// How a branch's merge request is found: the forge in the app, a fake in tests.
pub trait MrLookup: Send + Sync {
    /// Blocking: may run git and call the network.
    fn lookup(&self, branch: &BranchRef) -> Lookup;
}

/// The forge's `source_branch` lookup, for hosts with a token in the store. Never logs nor
/// shows the token.
pub struct ForgeLookup {
    store: Arc<dyn TokenStore>,
    /// The hosts holding a token, read once without asking for any secret.
    hosts: Vec<String>,
}

impl ForgeLookup {
    /// Blocking: lists the store's hosts.
    pub fn new(store: Arc<dyn TokenStore>) -> ForgeLookup {
        let hosts = store.hosts();
        ForgeLookup { store, hosts }
    }

    /// Whether any host holds a token: without one there is nothing to look up.
    pub fn has_hosts(&self) -> bool {
        !self.hosts.is_empty()
    }
}

impl MrLookup for ForgeLookup {
    fn lookup(&self, branch: &BranchRef) -> Lookup {
        let Ok(task) = sh1ft_git::resolve(&branch.checkout) else {
            return Lookup::Unknown;
        };
        if task.branch != branch.branch {
            return Lookup::Unknown;
        }
        let Some(remote) = sh1ft_git::origin_url(&task)
            .ok()
            .and_then(|url| parse_remote(&url))
        else {
            return Lookup::NoMr;
        };
        if !self.hosts.contains(&remote.host) {
            return Lookup::Unknown;
        }
        let Some(token) = self.store.get(&remote.host) else {
            return Lookup::Unknown;
        };
        let Ok(gitlab) = GitLab::for_host(&remote.host, &token) else {
            return Lookup::Unknown;
        };
        drop(token);
        match gitlab.open_mr(&remote.project, &branch.branch) {
            Ok(Some(url)) if mr_url_opens(&url, &remote.host) => {
                Lookup::Found(mr_entry(url, &branch.branch, &remote.host, &remote.project))
            }
            Ok(_) => Lookup::NoMr,
            Err(_) => Lookup::Unknown,
        }
    }
}

/// A merge request's palette entry: titled after its number and branch, its project
/// `host/path` as the forge names it.
pub fn mr_entry(url: String, branch: &str, host: &str, project: &str) -> Entry {
    let title = match crate::diff::mr::mr_iid(&url) {
        Some(iid) => format!("!{iid} {branch}"),
        None => branch.to_owned(),
    };
    Entry::MergeRequest {
        url: crate::diff::review::sanitize(&url),
        title: crate::diff::review::sanitize(&title),
        project: crate::diff::review::sanitize(&format!("{host}/{project}")),
        host: host.to_owned(),
    }
}

/// At most this many lookup threads alive at once...
pub const MR_CONCURRENCY: usize = 4;
/// ...each answer given up after this long.
pub const MR_TIMEOUT: Duration = Duration::from_secs(5);

/// The session's lookup slots: [`MR_CONCURRENCY`], shared by every opening, so threads still
/// running from a closed palette count too.
pub fn lookup_slots() -> Arc<Semaphore> {
    static SLOTS: LazyLock<Arc<Semaphore>> =
        LazyLock::new(|| Arc::new(Semaphore::new(MR_CONCURRENCY)));
    SLOTS.clone()
}

/// Looks each branch's merge request up on a blocking thread, answers as they come. Each thread
/// holds one of `slots` until it really ends; its answer is given up as [`Lookup::Unknown`]
/// after `timeout` (from when it started), which frees no slot. Dropping the stream stops
/// waiting: running threads end on their own, their answers dropped, their slots then freed.
pub fn find_merge_requests(
    lookup: Arc<dyn MrLookup>,
    branches: Vec<BranchRef>,
    timeout: Duration,
    slots: Arc<Semaphore>,
) -> impl Stream<Item = (BranchRef, Lookup)> {
    futures::stream::iter(branches)
        .map(move |branch| {
            let lookup = lookup.clone();
            let slots = slots.clone();
            async move {
                let slot = slots.acquire_arc().await;
                let probe = branch.clone();
                let work = smol::unblock(move || {
                    let found = lookup.lookup(&probe);
                    drop(slot);
                    found
                });
                let timer = smol::Timer::after(timeout);
                match future::select(work, timer).await {
                    Either::Left((found, _)) => (branch, found),
                    Either::Right(_) => (branch, Lookup::Unknown),
                }
            }
        })
        .buffer_unordered(MR_CONCURRENCY)
}

/// The merge requests found this session, by branch: `None` when there is definitely none.
#[derive(Default)]
pub struct MrCache(pub HashMap<BranchRef, Option<Entry>>);

impl gpui::Global for MrCache {}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use smol::lock::Semaphore;

    use super::*;

    const CLAUDE: Agent = AGENTS[0];

    #[test]
    fn agents_on_path_finds_only_executables() {
        let dir = tempfile::tempdir().unwrap();
        for (name, mode) in [("vibe", 0o755), ("claude", 0o755), ("codex", 0o644)] {
            let path = dir.path().join(name);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let path = format!("relative/bin:{}", dir.path().display());
        let names: Vec<&str> = agents_on_path(&path).iter().map(|a| a.command).collect();
        assert_eq!(names, ["claude", "vibe"], "codex is not executable");
        assert!(agents_on_path("").is_empty());
    }

    /// A `PATH` of one folder holding an executable `claude`, `codex` and `vibe` that print
    /// their argument count, then each argument on its own line.
    fn fake_agents() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        for agent in &AGENTS {
            let path = dir.path().join(agent.command);
            std::fs::write(&path, "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\"\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = dir.path().display().to_string();
        (dir, path)
    }

    /// [`start_task_recipe`] in `/x`, the agents found in a fresh [`fake_agents`] folder.
    fn recipe_for(agent: Option<&Agent>, query: &str) -> Result<Recipe, String> {
        let (_dir, path) = fake_agents();
        start_task_recipe(agent, query, "/x".into(), &path)
    }

    #[test]
    fn the_query_reaches_the_agent_as_one_untouched_argument() {
        let (dir, path) = fake_agents();
        let query = r"x\'; touch /tmp/pwn; ' $(id) `id` it's";
        let r = start_task_recipe(Some(&CLAUDE), query, dir.path().into(), &path).unwrap();
        assert_eq!(r.argv[0], dir.path().join("claude").display().to_string());
        assert_eq!(r.launch, Launch::Args, "never quoted into a script");
        let mut argv = crate::recipe::launch_argv("/bin/bash", &r);
        assert_eq!(argv[1..5], ["-l", "-c", crate::recipe::POSIX_EXEC, "bash"]);
        // No login: the owner's profile stays out of the test.
        argv.remove(1);
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .env("HOME", dir.path())
            .output()
            .unwrap();
        let printed = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            printed,
            format!("2\n--\n{query}\n"),
            "`--`, then the query as typed, one argument"
        );
    }

    #[test]
    fn an_agent_missing_from_the_path_is_refused() {
        let refused = start_task_recipe(Some(&CLAUDE), "fix it", "/x".into(), "").unwrap_err();
        assert!(refused.contains("Claude Code"), "{refused}");
    }

    #[test]
    fn the_query_follows_a_double_dash() {
        let r = recipe_for(Some(&CLAUDE), "fix --help me").unwrap();
        assert!(r.argv[0].ends_with("/claude"), "{:?}", r.argv);
        assert_eq!(r.argv[1..], ["--", "fix --help me"]);
        assert_eq!(r.cwd, Path::new("/x"));
        let r = recipe_for(Some(&CLAUDE), "it's $(rm -rf ~); `x`").unwrap();
        assert_eq!(r.argv[2], "it's $(rm -rf ~); `x`", "one argument, verbatim");
    }

    #[test]
    fn a_query_read_as_an_option_is_refused() {
        for agent in &AGENTS {
            let refused = recipe_for(Some(agent), "--help me").unwrap_err();
            assert!(refused.contains(agent.name), "{refused}");
        }
    }

    #[test]
    fn no_agent_starts_a_shell() {
        assert!(recipe_for(None, "x").unwrap().argv.is_empty());
    }

    struct Slow;

    impl MrLookup for Slow {
        fn lookup(&self, _: &BranchRef) -> Lookup {
            std::thread::sleep(Duration::from_secs(2));
            Lookup::Found(found("late"))
        }
    }

    fn found(branch: &str) -> Entry {
        mr_entry(
            "https://gitlab.example.invalid/hotel/booking/-/merge_requests/7".into(),
            branch,
            "gitlab.example.invalid",
            "hotel/booking",
        )
    }

    fn refs(n: usize) -> Vec<BranchRef> {
        (0..n)
            .map(|i| BranchRef {
                checkout: format!("/w/auberge-marnegrise-{i}").into(),
                branch: format!("fix/date-picker-{i}"),
            })
            .collect()
    }

    #[test]
    fn a_lookup_that_times_out_adds_nothing() {
        let answers: Vec<(BranchRef, Lookup)> = smol::block_on(
            find_merge_requests(Arc::new(Slow), refs(1), Duration::from_millis(50), slots())
                .collect(),
        );
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].1, Lookup::Unknown, "no MergeRequest entry");
    }

    /// Answers after a short wait, counting how many run at once.
    struct Counting {
        now: AtomicUsize,
        most: AtomicUsize,
    }

    impl MrLookup for Counting {
        fn lookup(&self, branch: &BranchRef) -> Lookup {
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            self.now.fetch_sub(1, Ordering::SeqCst);
            Lookup::Found(found(&branch.branch))
        }
    }

    #[test]
    fn lookups_run_four_at_a_time_and_all_answer() {
        let counting = Arc::new(Counting {
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        });
        let answers: Vec<(BranchRef, Lookup)> = smol::block_on(
            find_merge_requests(counting.clone(), refs(10), Duration::from_secs(5), slots())
                .collect(),
        );
        assert_eq!(answers.len(), 10);
        assert!(answers.iter().all(|(_, l)| matches!(l, Lookup::Found(_))));
        assert!(counting.most.load(Ordering::SeqCst) <= MR_CONCURRENCY);
    }

    fn slots() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(MR_CONCURRENCY))
    }

    /// Hangs well past the timeout, counting how many run at once.
    struct Hanging {
        now: AtomicUsize,
        most: AtomicUsize,
    }

    impl MrLookup for Hanging {
        fn lookup(&self, _: &BranchRef) -> Lookup {
            let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(150));
            self.now.fetch_sub(1, Ordering::SeqCst);
            Lookup::NoMr
        }
    }

    #[test]
    fn a_hanging_lookup_keeps_its_slot_past_the_timeout() {
        let slots = slots();
        let hanging = Arc::new(Hanging {
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        });
        let answers: Vec<(BranchRef, Lookup)> = smol::block_on(
            find_merge_requests(
                hanging.clone(),
                refs(1),
                Duration::from_millis(10),
                slots.clone(),
            )
            .collect(),
        );
        assert_eq!(answers[0].1, Lookup::Unknown, "given up at the timeout");
        let held: Vec<_> = (0..MR_CONCURRENCY)
            .filter_map(|_| slots.try_acquire_arc())
            .collect();
        assert_eq!(
            held.len(),
            MR_CONCURRENCY - 1,
            "the hanging thread still holds its slot"
        );
        drop(held);
        std::thread::sleep(Duration::from_millis(400));
        let free: Vec<_> = (0..MR_CONCURRENCY)
            .filter_map(|_| slots.try_acquire_arc())
            .collect();
        assert_eq!(free.len(), MR_CONCURRENCY, "freed once its thread ends");
    }

    #[test]
    fn timed_out_lookups_never_run_more_than_four_threads() {
        let hanging = Arc::new(Hanging {
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        });
        let answers: Vec<(BranchRef, Lookup)> = smol::block_on(
            find_merge_requests(hanging.clone(), refs(10), Duration::from_millis(5), slots())
                .collect(),
        );
        assert_eq!(answers.len(), 10);
        assert!(answers.iter().all(|(_, l)| *l == Lookup::Unknown));
        std::thread::sleep(Duration::from_millis(400));
        let most = hanging.most.load(Ordering::SeqCst);
        assert!(most <= MR_CONCURRENCY, "{most} threads at once");
    }

    #[test]
    fn a_one_word_query_naming_an_agent_command_is_refused() {
        let refused = recipe_for(Some(&CLAUDE), "update").unwrap_err();
        assert!(
            refused.contains("\"update\" is a Claude Code command"),
            "{refused}"
        );
        assert!(recipe_for(Some(&CLAUDE), " Doctor ").is_err());
        let r = recipe_for(Some(&CLAUDE), "update the readme").unwrap();
        assert_eq!(r.argv[1..], ["--", "update the readme"]);
        assert!(recipe_for(Some(&AGENTS[1]), "exec").is_err());
        assert!(recipe_for(Some(&AGENTS[2]), "update").is_ok());
        assert!(
            recipe_for(None, "update").unwrap().argv.is_empty(),
            "a shell task is not an agent"
        );
    }

    #[test]
    fn only_https_urls_on_the_forge_host_open() {
        let host = "gitlab.example.invalid";
        assert!(mr_url_opens(
            "https://gitlab.example.invalid/hotel/booking/-/merge_requests/7",
            host
        ));
        for refused in [
            "http://gitlab.example.invalid/hotel/booking/-/merge_requests/7",
            "https://other.example.invalid/hotel/booking/-/merge_requests/7",
            "javascript:alert(1)",
            "https://user@gitlab.example.invalid/x",
            "https://gitlab.example.invalid.evil.invalid/x",
            "https://gitlab.example.invalid:8443/x",
            "https://gitlab.example.invalid\\@evil.invalid/x",
            "https://gitlab.example.invalid/x y",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!mr_url_opens(refused, host), "{refused}");
        }
        assert!(!mr_url_opens("https://gitlab.example.invalid/x", ""));
        assert!(mr_url_opens(
            "https://gitlab.example.invalid:8443/x",
            "gitlab.example.invalid:8443"
        ));
    }

    fn checkout(task: u64, checkout: &str, branch: &str) -> Checkout {
        Checkout {
            task,
            checkout: checkout.into(),
            repo: "/w/auberge-marnegrise/.git".into(),
            branch: Some(branch.into()),
        }
    }

    #[test]
    fn a_branch_already_checked_out_focuses_its_task() {
        let root = Path::new("/w/auberge-marnegrise");
        let git = Path::new("/w/auberge-marnegrise/.git");
        let open = [
            checkout(1, "/w/auberge-marnegrise", "main"),
            checkout(2, "/w/auberge-marnegrise-wt", "fix/date-picker"),
        ];
        assert_eq!(
            branch_plan("fix/date-picker", root, git, &open, &Unsure::default()),
            BranchPlan::Focus(2)
        );
        assert_eq!(
            branch_plan("feat/spa", root, git, &open, &Unsure::default()),
            BranchPlan::ShellOnly,
            "a task uses the main checkout: never switched under it"
        );
        assert_eq!(
            branch_plan("feat/spa", root, git, &open[1..], &Unsure::default()),
            BranchPlan::Switch
        );
        let other_repo = Checkout {
            repo: "/w/vaulnaire/.git".into(),
            ..checkout(3, "/w/vaulnaire", "feat/spa")
        };
        assert_eq!(
            branch_plan("feat/spa", root, git, &[other_repo], &Unsure::default()),
            BranchPlan::Switch,
            "the same name in another repository is not this branch"
        );
    }

    #[test]
    fn a_task_whose_terminal_has_no_folder_yet_blocks_the_switch() {
        use sh1ft_hc::{CoreEvent, TerminalInfo};
        let terminal = |address: &str, cwd: Option<&str>| TerminalInfo {
            address: address.into(),
            state: "live".into(),
            cwd: cwd.map(PathBuf::from),
            ..TerminalInfo::default()
        };
        let mut ws = Workspace::default();
        ws.apply(&CoreEvent::Snapshot(vec![
            terminal("agent", None),
            terminal("shell", Some("/w/auberge-marnegrise-wt")),
            terminal("other", Some("/w/vaulnaire")),
        ]));
        for (address, checkout, repo) in [
            (
                "shell",
                "/w/auberge-marnegrise-wt",
                "/w/auberge-marnegrise/.git",
            ),
            ("other", "/w/vaulnaire", "/w/vaulnaire/.git"),
        ] {
            let pane = ws.panes.iter_mut().find(|p| p.address == address).unwrap();
            pane.project = Some(crate::sections::Project {
                checkout: checkout.into(),
                repo: repo.into(),
                branch: Some("fix/date-picker".into()),
            });
        }
        let task = ws.tab_of("agent").unwrap().id;
        ws.move_leaf("shell", task);
        let unsure = unsure(&ws);
        assert_eq!(
            unsure,
            Unsure {
                repos: vec!["/w/auberge-marnegrise/.git".into()],
                anywhere: false,
            },
            "only the agent's task, by the repository of its other pane"
        );
        let root = Path::new("/w/auberge-marnegrise");
        let git = Path::new("/w/auberge-marnegrise/.git");
        let open = checkouts(&ws);
        assert_eq!(
            branch_plan("feat/spa", root, git, &open, &Unsure::default()),
            BranchPlan::Switch,
            "no folder says the main checkout is in use"
        );
        assert_eq!(
            branch_plan("feat/spa", root, git, &open, &unsure),
            BranchPlan::ShellOnly,
            "the agent may be in the main checkout: never switched under it"
        );
        assert_eq!(
            branch_plan(
                "feat/spa",
                Path::new("/w/brumelonde"),
                Path::new("/w/brumelonde/.git"),
                &open,
                &unsure
            ),
            BranchPlan::Switch,
            "another repository is not held back"
        );
        let other = ws.tab_of("other").unwrap().id;
        ws.move_leaf("shell", other);
        assert!(
            super::unsure(&ws).anywhere,
            "a task showing no repository may be anywhere"
        );
    }

    /// `git` in `dir`, away from the owner's config.
    fn git_in(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=Auberge de Marnegrise",
                "-c",
                "user.email=marnegrise@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn branches_are_listed_once_per_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let main = real(tmp.path()).join("auberge-marnegrise");
        std::fs::create_dir(&main).unwrap();
        git_in(&main, &["init", "-q", "-b", "main"]);
        git_in(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git_in(&main, &["branch", "fix/date-picker"]);
        let tree = main.with_file_name("auberge-marnegrise-wt");
        git_in(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                tree.to_str().unwrap(),
                "fix/date-picker",
            ],
        );
        let open = [
            Checkout {
                task: 1,
                checkout: main.clone(),
                repo: main.join(".git"),
                branch: Some("main".into()),
            },
            Checkout {
                task: 2,
                checkout: tree.clone(),
                repo: main.join(".git"),
                branch: Some("fix/date-picker".into()),
            },
        ];
        let listed: Vec<(String, Option<u64>, PathBuf, String)> = load_branches(&open)
            .into_iter()
            .map(|e| match e {
                Entry::Branch {
                    root,
                    name,
                    project,
                    task,
                } => (name, task, root, project),
                other => panic!("not a branch: {other:?}"),
            })
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "fix/date-picker".to_owned(),
                    Some(2),
                    main.clone(),
                    "auberge-marnegrise".to_owned()
                ),
                (
                    "main".to_owned(),
                    Some(1),
                    main.clone(),
                    "auberge-marnegrise".to_owned()
                ),
            ],
            "the worktree's repository is listed once, from its main checkout"
        );
        assert_eq!(
            plan_branch("fix/date-picker", &main, &open, &Unsure::default()),
            BranchOutcome::Focus(2)
        );
        assert_eq!(
            plan_branch("feat/spa", &main, &open, &Unsure::default()),
            BranchOutcome::Shell {
                root: main.clone(),
                note: Some(format!("{NOT_SWITCHED} to feat/spa.")),
            },
            "a task uses the main checkout: not switched (nothing written)"
        );
    }

    #[test]
    fn merge_requests_are_looked_up_once_per_branch_but_main() {
        let open = [
            checkout(1, "/w/auberge-marnegrise", "main"),
            checkout(2, "/w/auberge-marnegrise-wt", "fix/date-picker"),
            checkout(3, "/w/auberge-marnegrise-wt", "fix/date-picker"),
        ];
        assert_eq!(
            mr_branches(&open),
            [BranchRef {
                checkout: "/w/auberge-marnegrise-wt".into(),
                branch: "fix/date-picker".into()
            }]
        );
    }

    #[test]
    fn a_merge_request_is_titled_after_its_number_and_branch() {
        let Entry::MergeRequest { title, project, .. } = found("fix/date-picker") else {
            panic!("not a merge request");
        };
        assert_eq!(title, "!7 fix/date-picker");
        assert_eq!(project, "gitlab.example.invalid/hotel/booking");
    }
}
