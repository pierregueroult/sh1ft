//! What each shell sh1ft opens gets to reach the API: the socket, its token, and the `sh1ft`
//! command first on its `PATH`.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use super::tokens::{ApiTokens, Issued};

/// The API's socket in the run folder.
pub const SOCKET: &str = "api.sock";
/// The folder in the run folder holding the `sh1ft` link.
pub const BIN: &str = "bin";
/// What the shells type, and the binary it runs.
const COMMAND: &str = "sh1ft";
const CLI: &str = "sh1ft-cli";
/// Set on every shell sh1ft opens, so a profile can tell it apart.
pub const TERMINAL: &str = "SH1FT_TERMINAL";

/// Where the panes find the API; set once the core runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellEnv {
    pub socket: PathBuf,
    pub bin_dir: PathBuf,
    /// The login shell's `PATH`.
    pub path: String,
}

impl gpui::Global for ShellEnv {}

impl ShellEnv {
    /// For the run folder `run` and the login `PATH`.
    pub fn new(run: &Path, path: String) -> ShellEnv {
        ShellEnv {
            socket: run.join(SOCKET),
            bin_dir: run.join(BIN),
            path,
        }
    }

    /// A new shell's variables, with its token.
    pub fn vars(&self, token: &str) -> BTreeMap<String, String> {
        let bin = self.bin_dir.to_string_lossy();
        let path = if self.path.is_empty() {
            bin.into_owned()
        } else {
            format!("{bin}:{}", self.path)
        };
        BTreeMap::from([
            (TERMINAL.to_owned(), "1".to_owned()),
            (
                sh1ft_api::ENV_SOCKET.to_owned(),
                self.socket.to_string_lossy().into_owned(),
            ),
            (sh1ft_api::ENV_TOKEN.to_owned(), token.to_owned()),
            ("PATH".to_owned(), path),
        ])
    }
}

/// A new shell's environment. With the API set up (`env` and `tokens`), its variables and a
/// fresh token to bind once the terminal runs; else `SH1FT_TERMINAL` alone.
pub fn new_shell(
    env: Option<&ShellEnv>,
    tokens: Option<&ApiTokens>,
) -> (BTreeMap<String, String>, Option<Issued>) {
    match (env, tokens) {
        (Some(env), Some(tokens)) => {
            let issued = tokens.issue();
            (env.vars(&issued.token), Some(issued))
        }
        _ => (
            BTreeMap::from([(TERMINAL.to_owned(), "1".to_owned())]),
            None,
        ),
    }
}

/// Makes `<bin_dir>/sh1ft` a link to the bundled command, replacing a stale one. The command
/// may be missing (a dev build without it): the link then waits for it.
pub fn link_cli(bin_dir: &Path) -> io::Result<()> {
    link_to(bin_dir, &cli_target(&std::env::current_exe()?))
}

/// `Contents/Helpers/bin/sh1ft-cli` in the bundle, else `sh1ft-cli` beside the executable (a
/// dev build's `target/<profile>`).
fn cli_target(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap_or(Path::new("."));
    if let Some(contents) = dir.parent() {
        let bundled = contents.join("Helpers/bin").join(CLI);
        if bundled.is_file() {
            return bundled;
        }
    }
    dir.join(CLI)
}

/// Points `<bin_dir>/sh1ft` at `target` through a link made aside and renamed over the old
/// one, so a shell never finds the command missing.
fn link_to(bin_dir: &Path, target: &Path) -> io::Result<()> {
    let link = bin_dir.join(COMMAND);
    if std::fs::read_link(&link).is_ok_and(|t| t == target) {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(bin_dir)?;
    let tmp = bin_dir.join(format!(".{COMMAND}.tmp"));
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, &link)
}

#[cfg(test)]
mod tests {
    use super::super::tokens::{FILE, Tokens};
    use super::*;

    #[test]
    fn vars_prepend_bin_dir() {
        let env = ShellEnv::new(Path::new("/r/run"), "/usr/bin:/bin".into());
        let vars = env.vars("abc");
        assert_eq!(vars["SH1FT_TERMINAL"], "1");
        assert_eq!(vars[sh1ft_api::ENV_SOCKET], "/r/run/api.sock");
        assert_eq!(vars[sh1ft_api::ENV_TOKEN], "abc");
        assert_eq!(vars["PATH"], "/r/run/bin:/usr/bin:/bin");
        assert_eq!(vars.len(), 4);
    }

    /// What a new pane's `RunRequest` carries once the API is set up.
    #[test]
    fn new_shell_gets_the_api_and_a_bound_token() {
        let tmp = tempfile::tempdir().unwrap();
        let env = ShellEnv::new(tmp.path(), "/usr/bin:/bin".into());
        let tokens = ApiTokens::new(Tokens::load(tmp.path().join(FILE)));
        let (vars, issued) = new_shell(Some(&env), Some(&tokens));
        let issued = issued.expect("a token");
        assert_eq!(vars["SH1FT_TERMINAL"], "1");
        assert_eq!(
            Path::new(&vars[sh1ft_api::ENV_SOCKET]),
            tmp.path().join("api.sock")
        );
        assert_eq!(vars[sh1ft_api::ENV_TOKEN], issued.token);
        let bin = tmp.path().join("bin");
        assert!(vars["PATH"].starts_with(&format!("{}:", bin.display())));
        let token = issued.token.clone();
        issued.bind("t1", None).unwrap();
        assert_eq!(tokens.lock().terminal_of(&token), Some("t1"));
    }

    #[test]
    fn without_the_api_only_the_marker() {
        let (vars, issued) = new_shell(None, None);
        assert!(issued.is_none());
        assert_eq!(
            vars,
            BTreeMap::from([("SH1FT_TERMINAL".to_owned(), "1".to_owned())])
        );
    }

    #[test]
    fn empty_path_is_only_bin_dir() {
        let env = ShellEnv::new(Path::new("/r/run"), String::new());
        assert_eq!(env.vars("abc")["PATH"], "/r/run/bin");
    }

    #[test]
    fn bundle_target_is_in_helpers() {
        let tmp = tempfile::tempdir().unwrap();
        let contents = tmp.path().join("sh1ft.app/Contents");
        let helper = contents.join("Helpers/bin/sh1ft-cli");
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "").unwrap();
        let exe = contents.join("MacOS/sh1ft");
        assert_eq!(cli_target(&exe), helper);
    }

    #[test]
    fn dev_target_is_beside_the_executable() {
        let exe = Path::new("/w/target/debug/sh1ft");
        assert_eq!(cli_target(exe), Path::new("/w/target/debug/sh1ft-cli"));
    }

    #[test]
    fn link_replaces_a_stale_one() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
        link_to(&bin, &old).unwrap();
        assert_eq!(std::fs::read_link(bin.join("sh1ft")).unwrap(), old);
        link_to(&bin, &new).unwrap();
        assert_eq!(std::fs::read_link(bin.join("sh1ft")).unwrap(), new);
        link_to(&bin, &new).unwrap();
        let entries = std::fs::read_dir(&bin).unwrap().count();
        assert_eq!(entries, 1, "no temporary link left");
    }
}
