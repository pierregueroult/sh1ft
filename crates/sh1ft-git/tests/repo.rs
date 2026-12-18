//! Temporary repositories driven by the real `git`, isolated from the owner's configuration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use sh1ft_git::{FileStatus, GitError, Limits, LineKind, Task};
use tempfile::TempDir;

/// Keeps the owner's global and system git config (hooks, signing, aliases) out of the library's
/// own `git` calls. Every test calls it before running anything, and `Once` makes the other
/// threads wait until it is done, so no thread reads the environment while it changes.
/// Variables a git hook exports that would redirect `git -C` to the hook's repository.
const REPO_VARS: [&str; 3] = ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"];

fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: runs once, before any test thread spawns a process or reads the environment
        // (each test calls `isolate` first and `Once` blocks it until this returns).
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            // Set when the suite runs from a git hook: they would point every call elsewhere.
            for var in REPO_VARS {
                std::env::remove_var(var);
            }
        }
    });
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Hôtel Vaulnaire",
            "-c",
            "user.email=vaulnaire@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove(REPO_VARS[0])
        .env_remove(REPO_VARS[1])
        .env_remove(REPO_VARS[2])
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

struct Repo {
    _tmp: TempDir,
    path: PathBuf,
}

impl Repo {
    /// A repository whose default branch is `branch`, with one commit holding `files`.
    fn with_branch(branch: &str, files: &[(&str, &str)]) -> Repo {
        isolate();
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("repo");
        std::fs::create_dir(&path).unwrap();
        git_in(&path, &["init", "-q", "-b", branch]);
        let repo = Repo { _tmp: tmp, path };
        for (name, body) in files {
            repo.write(name, body);
        }
        if !files.is_empty() {
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-q", "-m", "init"]);
        }
        repo
    }

    fn new(files: &[(&str, &str)]) -> Repo {
        Repo::with_branch("main", files)
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.path, args)
    }

    fn write(&self, name: &str, body: &str) {
        let file = self.path.join(name);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(file, body).unwrap();
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn task(&self) -> Task {
        sh1ft_git::resolve(&self.path).expect("resolves")
    }

    /// A bare repository beside this one, set as `origin`.
    fn bare_origin(&self) -> PathBuf {
        let bare = self.path.parent().unwrap().join("origin.git");
        git_in(
            self.path.parent().unwrap(),
            &["init", "-q", "--bare", "origin.git"],
        );
        self.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        bare
    }
}

fn status_of(diff: &sh1ft_git::Diff, path: &str) -> FileStatus {
    diff.files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} in {:?}", diff.files))
        .status
}

#[test]
fn resolve_refuses_outside_repo() {
    isolate();
    let tmp = TempDir::new().unwrap();
    assert_eq!(sh1ft_git::resolve(tmp.path()), Err(GitError::NotInRepo));
    assert_eq!(
        sh1ft_git::resolve(&tmp.path().join("missing")),
        Err(GitError::NotInRepo)
    );
}

#[test]
fn resolve_finds_root_and_branch_from_a_subfolder() {
    let repo = Repo::new(&[("src/a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "feat/x"]);
    let task = sh1ft_git::resolve(&repo.path.join("src")).unwrap();
    assert_eq!(task.branch, "feat/x");
    assert_eq!(
        task.root.canonicalize().unwrap(),
        repo.path.canonicalize().unwrap()
    );
    assert!(task.common_dir.is_absolute());
}

#[test]
fn resolve_refuses_detached_head() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["update-ref", "--no-deref", "HEAD", "HEAD"]);
    assert_eq!(sh1ft_git::resolve(&repo.path), Err(GitError::DetachedHead));
}

#[test]
fn common_dir_works_on_detached_head() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    std::fs::create_dir(repo.path.join("src")).unwrap();
    repo.git(&["checkout", "-q", "--detach"]);
    let expected = repo.path.join(".git").canonicalize().unwrap();
    assert_eq!(sh1ft_git::common_dir(&repo.path.join("src")), Ok(expected));
    let tmp = TempDir::new().unwrap();
    assert_eq!(sh1ft_git::common_dir(tmp.path()), Err(GitError::NotInRepo));
}

/// Only a folder git positively says is in no repository is `NotInRepo`: a missing one, a file,
/// or a folder inside `.git` (no work tree) is a failure, never "no repository".
#[test]
fn common_dir_tells_no_repository_from_a_failure() {
    let tmp = TempDir::new().unwrap();
    let plain = tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    assert_eq!(sh1ft_git::common_dir(&plain), Err(GitError::NotInRepo));
    let missing = tmp.path().join("gone");
    assert!(
        matches!(sh1ft_git::common_dir(&missing), Err(GitError::Failed(_))),
        "a missing folder"
    );
    let file = tmp.path().join("rooms.txt");
    std::fs::write(&file, "Chambre 11\n").unwrap();
    assert!(
        matches!(sh1ft_git::common_dir(&file), Err(GitError::Failed(_))),
        "a file"
    );
    let repo = Repo::new(&[("a.txt", "a\n")]);
    assert!(
        matches!(
            sh1ft_git::common_dir(&repo.path.join(".git")),
            Err(GitError::Failed(_))
        ),
        "inside .git, no work tree"
    );
}

#[test]
fn worktree_is_same_repository() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let wt = repo.path.parent().unwrap().join("wt");
    repo.git(&["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()]);
    let main = repo.task();
    let other = sh1ft_git::resolve(&wt).unwrap();
    assert_eq!(other.branch, "feat");
    assert_ne!(main.root, other.root);
    assert!(sh1ft_git::same_repository(&main, &other));
}

#[test]
fn other_repo_is_not_same_repository() {
    let a = Repo::new(&[("a.txt", "a\n")]);
    let b = Repo::new(&[("a.txt", "a\n")]);
    assert!(!sh1ft_git::same_repository(&a.task(), &b.task()));
    assert!(sh1ft_git::same_repository(&a.task(), &a.task()));
}

#[test]
fn default_branch_prefers_origin_head() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["branch", "trunk"]);
    repo.bare_origin();
    repo.git(&["push", "-q", "origin", "trunk"]);
    repo.git(&["fetch", "-q", "origin"]);
    repo.git(&["remote", "set-head", "origin", "trunk"]);
    assert_eq!(sh1ft_git::default_branch(&repo.task()).unwrap(), "trunk");
}

#[test]
fn default_branch_falls_back_to_master() {
    let repo = Repo::with_branch("master", &[("a.txt", "a\n")]);
    assert_eq!(sh1ft_git::default_branch(&repo.task()).unwrap(), "master");
}

#[test]
fn the_diff_names_the_branch_it_is_compared_with() {
    let repo = Repo::new(&[("a.txt", "a1\n")]);
    repo.write("a.txt", "a1\na2\n");
    let on_main = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    assert_eq!(on_main.base_branch, None, "only uncommitted changes");
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.commit_all("change a");
    let on_feat = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    assert_eq!(on_feat.base_branch.as_deref(), Some("main"));
}

#[test]
fn diff_against_merge_base_plus_dirty_plus_untracked() {
    let repo = Repo::new(&[("a.txt", "a1\na2\n"), ("b.txt", "b1\n"), ("d.txt", "d1\n")]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.write("a.txt", "a1\na2 changed\n");
    repo.commit_all("change a");
    // The default branch moves on after the fork: its change is not the task's.
    repo.git(&["switch", "-q", "main"]);
    repo.write("d.txt", "d1 on main\n");
    repo.commit_all("main moves");
    repo.git(&["switch", "-q", "feat"]);
    repo.write("b.txt", "b1\nb2\n");
    repo.write("c.txt", "c1\nc2\nc3\n");

    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    let base = repo.git(&["merge-base", "HEAD", "main"]);
    assert_eq!(diff.base.as_deref(), Some(base.as_str()));
    assert!(!diff.on_demand);
    let paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert_eq!(status_of(&diff, "a.txt"), FileStatus::Modified);
    assert_eq!(status_of(&diff, "b.txt"), FileStatus::Modified);
    assert_eq!(status_of(&diff, "c.txt"), FileStatus::Untracked);

    let a = diff.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert_eq!((a.added, a.removed), (1, 1));
    let hunk = &a.hunks.as_ref().unwrap()[0];
    assert!(
        hunk.header.starts_with("@@ -1,2 +1,2 @@"),
        "{}",
        hunk.header
    );
    let kinds: Vec<(LineKind, Option<u32>, Option<u32>, &str)> = hunk
        .lines
        .iter()
        .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (LineKind::Context, Some(1), Some(1), "a1"),
            (LineKind::Removed, Some(2), None, "a2"),
            (LineKind::Added, None, Some(2), "a2 changed"),
        ]
    );

    let c = diff.files.iter().find(|f| f.path == "c.txt").unwrap();
    assert_eq!((c.added, c.removed), (3, 0));
    let lines = &c.hunks.as_ref().unwrap()[0].lines;
    assert_eq!(lines.len(), 3);
    assert!(lines.iter().all(|l| l.kind == LineKind::Added));
    assert_eq!(lines[2].new_no, Some(3));

    assert!(sh1ft_git::is_dirty(&task).unwrap());
    assert_eq!(
        sh1ft_git::commit_subjects(&task, &base).unwrap(),
        vec!["change a"]
    );
    let text = sh1ft_git::unified(&task).unwrap();
    assert!(text.contains("+a2 changed"), "{text}");
    assert!(text.contains("+b2"), "{text}");
    assert!(text.contains("+++ b/c.txt"), "{text}");
    assert!(text.contains("+c3"), "{text}");
    assert!(!text.contains("d1 on main"), "{text}");
}

#[test]
fn clean_repo_is_not_dirty_and_untracked_counts() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let task = repo.task();
    assert!(!sh1ft_git::is_dirty(&task).unwrap());
    repo.write("new.txt", "n\n");
    assert!(sh1ft_git::is_dirty(&task).unwrap());
}

#[test]
fn on_default_branch_only_uncommitted() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.write("a.txt", "a\nb\n");
    let diff = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    assert_eq!(diff.base, None);
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.files[0].status, FileStatus::Modified);
}

#[test]
fn no_default_branch_gives_uncommitted_only() {
    let repo = Repo::with_branch("trunk", &[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.write("committed.txt", "c\n");
    repo.commit_all("on feat");
    repo.write("a.txt", "a\nmore\n");
    let task = repo.task();
    assert_eq!(
        sh1ft_git::default_branch(&task),
        Err(GitError::NoDefaultBranch)
    );
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert_eq!(diff.base, None);
    let paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["a.txt"]);
}

#[test]
fn unrelated_histories_give_uncommitted_only() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "--orphan", "island"]);
    repo.write("i.txt", "i\n");
    repo.git(&["add", "i.txt"]);
    repo.git(&["commit", "-q", "-m", "island"]);
    repo.write("i.txt", "i\nj\n");
    let diff = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    assert_eq!(diff.base, None);
    assert_eq!(diff.files.len(), 1, "{:?}", diff.files);
    assert_eq!(status_of(&diff, "i.txt"), FileStatus::Modified);
}

#[test]
fn repo_without_commit_shows_everything_added() {
    let repo = Repo::new(&[]);
    repo.write("staged.txt", "s\n");
    repo.git(&["add", "staged.txt"]);
    repo.write("loose.txt", "l\n");
    let task = repo.task();
    assert_eq!(task.branch, "main");
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert_eq!(diff.base, None);
    assert_eq!(status_of(&diff, "staged.txt"), FileStatus::Added);
    assert_eq!(status_of(&diff, "loose.txt"), FileStatus::Untracked);
    assert!(sh1ft_git::unified(&task).unwrap().contains("+s"));
}

#[test]
fn rename_and_spaces_parse() {
    let body = "one\ntwo\nthree\nfour\nfive\nsix\n";
    let repo = Repo::new(&[("a b.txt", body)]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.git(&["mv", "a b.txt", "c d.txt"]);
    repo.write("c d.txt", &format!("{body}seven\n"));
    let diff = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    assert_eq!(diff.files.len(), 1, "{:?}", diff.files);
    let file = &diff.files[0];
    assert_eq!(file.path, "c d.txt");
    assert_eq!(file.old_path.as_deref(), Some("a b.txt"));
    assert_eq!(file.status, FileStatus::Renamed);
    assert_eq!((file.added, file.removed), (1, 0));
    let lines = &file.hunks.as_ref().unwrap()[0].lines;
    assert!(
        lines
            .iter()
            .any(|l| l.kind == LineKind::Added && l.text == "seven" && l.new_no == Some(7))
    );
}

#[test]
fn binary_file_has_no_hunks() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    std::fs::write(repo.path.join("blob.bin"), [0u8, 1, 2, 0, 3]).unwrap();
    repo.commit_all("blob");
    std::fs::write(repo.path.join("loose.bin"), [0xffu8, 0xfe, 0]).unwrap();
    let diff = sh1ft_git::diff(&repo.task(), &Limits::DEFAULT).unwrap();
    for name in ["blob.bin", "loose.bin"] {
        let file = diff.files.iter().find(|f| f.path == name).unwrap();
        assert!(file.binary, "{name}");
        assert_eq!(file.hunks, None, "{name}");
    }
}

#[test]
fn large_diff_goes_on_demand() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    for i in 0..301 {
        repo.write(&format!("many/f{i:03}.txt"), &format!("line {i}\n"));
    }
    repo.commit_all("many");
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert!(diff.on_demand);
    assert_eq!(diff.files.len(), 301);
    assert!(diff.files.iter().all(|f| f.hunks.is_none()));
    assert!(diff.files.iter().all(|f| f.added == 1));
    let hunks = sh1ft_git::file_hunks(&task, diff.base.as_deref(), "many/f007.txt", None)
        .unwrap()
        .unwrap();
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].lines[0].text, "line 7");
}

#[test]
fn too_many_lines_goes_on_demand() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let big: String = (0..20).map(|i| format!("{i}\n")).collect();
    repo.write("a.txt", &big);
    let limits = Limits {
        max_lines: 10,
        ..Limits::DEFAULT
    };
    let diff = sh1ft_git::diff(&repo.task(), &limits).unwrap();
    assert!(diff.on_demand);
    assert_eq!(diff.files[0].hunks, None);
}

#[test]
fn big_untracked_is_too_large() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    std::fs::write(repo.path.join("big.txt"), vec![b'x'; 1_048_577]).unwrap();
    repo.write("small.txt", "s\n");
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    let big = diff.files.iter().find(|f| f.path == "big.txt").unwrap();
    assert!(big.too_large);
    assert_eq!(big.hunks, None);
    assert_eq!(big.status, FileStatus::Untracked);
    let small = diff.files.iter().find(|f| f.path == "small.txt").unwrap();
    assert!(!small.too_large);
    assert_eq!(small.hunks.as_ref().unwrap()[0].lines[0].text, "s");
    assert!(!diff.on_demand);
}

#[test]
fn untracked_symlink_is_not_followed() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let secret = repo.path.parent().unwrap().join("secret.txt");
    std::fs::write(&secret, "do not read\n").unwrap();
    std::os::unix::fs::symlink(&secret, repo.path.join("link")).unwrap();
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    let link = diff.files.iter().find(|f| f.path == "link").unwrap();
    let lines = &link.hunks.as_ref().unwrap()[0].lines;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, secret.to_str().unwrap());
    assert!(!sh1ft_git::unified(&task).unwrap().contains("do not read"));
}

#[test]
fn origin_url_needs_an_origin() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    assert_eq!(sh1ft_git::origin_url(&repo.task()), Err(GitError::NoOrigin));
    let bare = repo.bare_origin();
    assert_eq!(
        sh1ft_git::origin_url(&repo.task()).unwrap(),
        bare.to_str().unwrap()
    );
}

#[test]
fn push_refuses_default_branch() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let bare = repo.bare_origin();
    assert_eq!(
        sh1ft_git::push(&repo.task(), "main"),
        Err(GitError::DefaultBranch)
    );
    let refs = git_in(&bare, &["for-each-ref"]);
    assert_eq!(refs, "");
}

/// `master` is never pushed, even when the default branch is named otherwise.
#[test]
fn push_refuses_master_whatever_the_default() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let bare = repo.bare_origin();
    repo.git(&["switch", "-q", "-c", "master"]);
    assert_eq!(
        sh1ft_git::push(&repo.task(), "trunk"),
        Err(GitError::DefaultBranch)
    );
    assert_eq!(git_in(&bare, &["for-each-ref"]), "");
}

#[test]
fn push_without_origin_is_no_origin() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    assert_eq!(
        sh1ft_git::push(&repo.task(), "main"),
        Err(GitError::NoOrigin)
    );
}

#[test]
fn push_sets_upstream_on_bare_origin() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let bare = repo.bare_origin();
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.write("b.txt", "b\n");
    repo.commit_all("b");
    sh1ft_git::push(&repo.task(), "main").unwrap();
    assert_eq!(
        git_in(&bare, &["rev-parse", "refs/heads/feat"]),
        repo.git(&["rev-parse", "HEAD"])
    );
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "feat@{upstream}"]),
        "origin/feat"
    );
}

/// A repository allowing `ext::` and pushing to an `ext::` URL: the push refuses the transport,
/// so the command it names never runs.
#[test]
fn push_never_runs_an_ext_transport() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.bare_origin();
    let parent = repo.path.parent().unwrap();
    let marker = parent.join("ext-ran");
    let script = parent.join("ext.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    repo.git(&["config", "protocol.ext.allow", "always"]);
    let url = format!("ext::{}", script.display());
    repo.git(&["config", "remote.origin.pushurl", &url]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    assert!(matches!(
        sh1ft_git::push(&repo.task(), "main"),
        Err(GitError::Failed(_))
    ));
    assert!(!marker.exists(), "the ext:: command ran");
}

#[test]
fn branch_named_dash_is_safe() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let bare = repo.bare_origin();
    repo.git(&["update-ref", "refs/heads/-x", "HEAD"]);
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/-x"]);
    let task = repo.task();
    assert_eq!(task.branch, "-x");
    sh1ft_git::push(&task, "main").unwrap();
    assert_eq!(
        git_in(&bare, &["rev-parse", "refs/heads/-x"]),
        repo.git(&["rev-parse", "HEAD"])
    );
}

#[test]
fn branch_named_plus_never_forces() {
    // `+name` is a valid branch name, and a leading `+` in a refspec means force.
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let bare = repo.bare_origin();
    repo.git(&["switch", "-q", "-c", "+feat"]);
    repo.write("b.txt", "b\n");
    repo.commit_all("first");
    let task = repo.task();
    assert_eq!(task.branch, "+feat");
    // The branch itself is pushed, under its own name.
    sh1ft_git::push(&task, "main").unwrap();
    let pushed = git_in(&bare, &["rev-parse", "refs/heads/+feat"]);
    assert_eq!(pushed, repo.git(&["rev-parse", "HEAD"]));
    // Rewrite the branch so the next push is not a fast-forward: it must be rejected.
    repo.git(&["commit", "-q", "--amend", "-m", "rewritten"]);
    assert!(matches!(
        sh1ft_git::push(&task, "main"),
        Err(GitError::Failed(_))
    ));
    assert_eq!(git_in(&bare, &["rev-parse", "refs/heads/+feat"]), pushed);
}

#[test]
fn diff_types_serialize_snake_case() {
    let json = serde_json::to_string(&(FileStatus::Untracked, LineKind::Context)).unwrap();
    assert_eq!(json, r#"["untracked","context"]"#);
}

#[test]
fn renamed_file_on_demand_keeps_the_pairing() {
    let body = "one\ntwo\nthree\nfour\nfive\nsix\n";
    let repo = Repo::new(&[("a b.txt", body)]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    for i in 0..301 {
        repo.write(&format!("many/f{i:03}.txt"), &format!("line {i}\n"));
    }
    repo.commit_all("many");
    repo.git(&["mv", "a b.txt", "c d.txt"]);
    repo.write("c d.txt", &format!("{body}seven\n"));
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert!(diff.on_demand);
    let entry = diff.files.iter().find(|f| f.path == "c d.txt").unwrap();
    assert_eq!(entry.old_path.as_deref(), Some("a b.txt"));
    assert_eq!((entry.added, entry.removed), (1, 0));
    let hunks = sh1ft_git::file_hunks(
        &task,
        diff.base.as_deref(),
        &entry.path,
        entry.old_path.as_deref(),
    )
    .unwrap()
    .unwrap();
    let lines: Vec<_> = hunks.iter().flat_map(|h| &h.lines).collect();
    let added: Vec<&str> = lines
        .iter()
        .filter(|l| l.kind == LineKind::Added)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(added, vec!["seven"]);
    assert!(lines.iter().all(|l| l.kind != LineKind::Removed));
    assert!(lines.iter().any(|l| l.kind == LineKind::Context));
}

#[test]
fn untracked_past_the_line_limit_is_not_read() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let big: String = (0..20).map(|i| format!("{i}\n")).collect();
    repo.write("a.txt", &big);
    repo.write("new.txt", "n1\nn2\nn3\n");
    let limits = Limits {
        max_lines: 10,
        ..Limits::DEFAULT
    };
    let diff = sh1ft_git::diff(&repo.task(), &limits).unwrap();
    assert!(diff.on_demand);
    let new = diff.files.iter().find(|f| f.path == "new.txt").unwrap();
    assert_eq!(
        new.added, 0,
        "read although the diff was already over the limit"
    );
    assert_eq!(new.hunks, None);
    // Still listed, and loadable on demand.
    let hunks = sh1ft_git::file_hunks(&repo.task(), diff.base.as_deref(), "new.txt", None)
        .unwrap()
        .unwrap();
    assert_eq!(hunks[0].lines.len(), 3);
}

#[test]
fn unified_stays_within_its_budget() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let big: String = (0..2000).map(|i| format!("line number {i}\n")).collect();
    repo.write("a.txt", &big);
    repo.write("u1.txt", "u\n");
    repo.write("u2.txt", "u\n");
    let task = repo.task();
    let full = sh1ft_git::unified(&task).unwrap();
    assert!(full.contains("+line number 1999"));
    assert!(full.contains("+++ b/u2.txt"));

    // Budget inside the tracked patch: cut there, at a line end, nothing untracked.
    let cut = sh1ft_git::unified_within(&task, 4000).unwrap();
    let (body, notice) = cut.trim_end().rsplit_once('\n').unwrap();
    assert!(body.len() <= 4000);
    assert!(
        notice.starts_with("Diff truncated at 4000 bytes") && notice.contains("2 untracked"),
        "{notice}"
    );
    assert!(full.starts_with(body));
    assert!(!cut.contains("u1.txt"));

    // Budget past the patch: the untracked files that do not fit are counted, not shown.
    let patch_len = full.find("diff --git a/u1.txt").unwrap();
    let one_untracked = full.find("diff --git a/u2.txt").unwrap();
    let cut = sh1ft_git::unified_within(&task, one_untracked + 10).unwrap();
    assert!(cut.contains("+++ b/u1.txt"));
    assert!(!cut.contains("u2.txt"));
    assert!(
        cut.ends_with("1 more untracked files are not shown\n"),
        "{}",
        &cut[patch_len..]
    );
}

/// A tracked file whose patch is over `UNIFIED_BUDGET` (few lines, so not on demand): git is
/// stopped at the budget and the file shows as too large, in the full diff and on demand.
#[test]
fn tracked_patch_over_the_budget_is_too_large() {
    let repo = Repo::new(&[("big.txt", "small\n"), ("a.txt", "a\n")]);
    let line = "x".repeat(64 * 1024);
    let lines = sh1ft_git::UNIFIED_BUDGET / line.len() + 8;
    let big: String = (0..lines).map(|i| format!("{i}{line}\n")).collect();
    repo.write("big.txt", &big);
    repo.write("a.txt", "a\nb\n");
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert!(!diff.on_demand);
    let file = diff.files.iter().find(|f| f.path == "big.txt").unwrap();
    assert!(file.too_large && file.hunks.is_none());
    let small = diff.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(!small.too_large && small.hunks.is_some());
    assert_eq!(
        sh1ft_git::file_hunks(&task, diff.base.as_deref(), "big.txt", None),
        Ok(None)
    );
}

/// Three tracked files of about 1.5 MiB of patch each: together over `UNIFIED_BUDGET`, so each
/// is read on its own, within one shared budget: the first two fit, the third is too large in
/// the full diff, though it loads alone on demand.
#[test]
fn tracked_files_share_one_budget() {
    let repo = Repo::new(&[
        ("b1.txt", "small\n"),
        ("b2.txt", "small\n"),
        ("b3.txt", "small\n"),
    ]);
    let line = "x".repeat(64 * 1024);
    let lines = sh1ft_git::UNIFIED_BUDGET * 3 / 8 / line.len();
    let big: String = (0..lines).map(|i| format!("{i}{line}\n")).collect();
    for name in ["b1.txt", "b2.txt", "b3.txt"] {
        repo.write(name, &big);
    }
    let task = repo.task();
    let diff = sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    assert!(!diff.on_demand);
    let shown: Vec<(&str, bool, bool)> = diff
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.too_large, f.hunks.is_some()))
        .collect();
    assert_eq!(
        shown,
        [
            ("b1.txt", false, true),
            ("b2.txt", false, true),
            ("b3.txt", true, false)
        ]
    );
    let alone = sh1ft_git::file_hunks(&task, diff.base.as_deref(), "b3.txt", None).unwrap();
    assert!(alone.is_some_and(|hunks| !hunks.is_empty()));
}

#[test]
fn fsmonitor_hook_never_runs_on_reads() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let marker = repo.path.parent().unwrap().join("fsmonitor-ran");
    let hook = repo.path.parent().unwrap().join("fsmonitor.sh");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    let mut perms = std::fs::metadata(&hook).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&hook, perms).unwrap();
    repo.git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    repo.write("a.txt", "a\nb\n");
    let task = repo.task();
    sh1ft_git::diff(&task, &Limits::DEFAULT).unwrap();
    sh1ft_git::is_dirty(&task).unwrap();
    sh1ft_git::unified(&task).unwrap();
    assert!(!marker.exists(), "the repository's fsmonitor hook ran");
}

#[test]
fn pushed_until_a_new_commit() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.bare_origin();
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.write("b.txt", "b\n");
    repo.commit_all("add b");
    let task = repo.task();
    assert!(!sh1ft_git::is_pushed(&task).unwrap(), "never pushed");
    sh1ft_git::push(&task, "main").unwrap();
    assert!(sh1ft_git::is_pushed(&task).unwrap());
    repo.write("c.txt", "c\n");
    repo.commit_all("add c");
    assert!(
        !sh1ft_git::is_pushed(&task).unwrap(),
        "a commit since the push"
    );
    assert_eq!(
        sh1ft_git::branch_subjects(&task).unwrap(),
        vec!["add b", "add c"]
    );
}

#[test]
fn local_branches_lists_heads() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["branch", "fix/date-picker"]);
    let branches = sh1ft_git::local_branches(&repo.task()).unwrap();
    assert_eq!(branches, ["fix/date-picker", "main"]);
}

#[test]
fn a_branch_name_with_shell_characters_is_listed_verbatim() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["branch", "a$b;c"]);
    let branches = sh1ft_git::local_branches(&repo.task()).unwrap();
    assert!(branches.iter().any(|b| b == "a$b;c"), "{branches:?}");
}

#[test]
fn switching_refuses_an_option_like_name() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["branch", "fix/date-picker"]);
    let task = repo.task();
    assert!(sh1ft_git::switch_branch(&task, "-f").is_err());
    assert!(sh1ft_git::switch_branch(&task, "").is_err());
    assert_eq!(repo.git(&["branch", "--show-current"]), "main");
    sh1ft_git::switch_branch(&task, "fix/date-picker").unwrap();
    assert_eq!(repo.git(&["branch", "--show-current"]), "fix/date-picker");
}

#[test]
fn switching_keeps_local_changes_and_reports_git() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "-q", "-c", "fix/date-picker"]);
    repo.write("a.txt", "changed on the branch\n");
    repo.commit_all("change a");
    repo.git(&["switch", "-q", "main"]);
    repo.write("a.txt", "local edit\n");
    let error = sh1ft_git::switch_branch(&repo.task(), "fix/date-picker").unwrap_err();
    assert!(matches!(error, GitError::Failed(_)), "{error:?}");
    assert_eq!(repo.git(&["branch", "--show-current"]), "main");
    assert_eq!(
        std::fs::read_to_string(repo.path.join("a.txt")).unwrap(),
        "local edit\n",
        "nothing discarded"
    );
}

#[test]
fn switching_never_creates_a_branch_from_a_remote() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.bare_origin();
    repo.git(&["push", "-q", "origin", "main:refs/heads/feat/remote-only"]);
    repo.git(&["fetch", "-q", "origin"]);
    assert!(sh1ft_git::switch_branch(&repo.task(), "feat/remote-only").is_err());
    assert_eq!(repo.git(&["branch", "--show-current"]), "main");
}

#[test]
fn a_branch_shadowed_by_a_tag_keeps_its_name() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["branch", "release"]);
    repo.git(&["tag", "release"]);
    let branches = sh1ft_git::local_branches(&repo.task()).unwrap();
    assert_eq!(branches, ["main", "release"]);
}
