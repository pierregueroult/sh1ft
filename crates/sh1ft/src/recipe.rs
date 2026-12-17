//! Recipes: a program and the folder it runs in, kept beyond the terminal running it so it
//! can run again.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A program and its folder. No program: a login shell in the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipe {
    #[serde(default)]
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub launch: Launch,
}

/// How a recipe's program goes through the login shell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Launch {
    /// `argv` quoted into the `-c` script: for argv from the config, never from typed text.
    #[default]
    Script,
    /// `argv` as the positional parameters of a constant `-c` script that execs them: no
    /// argument is ever read by a shell, the login environment still applies. Its first word is
    /// an absolute path, so an unknown shell runs it directly instead.
    Args,
}

/// The constant script that runs its positional parameters, for a POSIX shell.
pub const POSIX_EXEC: &str = r#"exec "$@""#;
/// The constant script that runs its arguments, for fish (`-c`'s extra arguments are `$argv`).
pub const FISH_EXEC: &str = "exec $argv";

/// The shell's file name, as `$0` and to pick a [`Launch::Args`] form.
fn shell_name(shell: &str) -> &str {
    shell.rsplit('/').next().unwrap_or(shell)
}

/// The argv that runs `recipe` through the login shell, so the user's `PATH` and profile
/// apply. A [`Launch::Args`] program never enters the script: POSIX shells get
/// `-c 'exec "$@"' <name> <argv>...`, fish `-c 'exec $argv' <argv>...`, any other shell the
/// argv itself, with no shell in between.
pub fn launch_argv(shell: &str, recipe: &Recipe) -> Vec<String> {
    if recipe.launch == Launch::Args && !recipe.argv.is_empty() {
        let name = shell_name(shell);
        let login = [shell.to_owned(), "-l".to_owned(), "-c".to_owned()];
        let mut argv = match name {
            "sh" | "bash" | "zsh" | "dash" | "ksh" => {
                let mut v = login.to_vec();
                v.extend([POSIX_EXEC.to_owned(), name.to_owned()]);
                v
            }
            "fish" => {
                let mut v = login.to_vec();
                v.push(FISH_EXEC.to_owned());
                v
            }
            _ => Vec::new(),
        };
        argv.extend(recipe.argv.iter().cloned());
        return argv;
    }
    let mut argv = vec![shell.to_owned(), "-l".to_owned()];
    if !recipe.argv.is_empty() {
        let command: Vec<String> = recipe.argv.iter().map(|a| quote(a)).collect();
        argv.extend(["-c".to_owned(), command.join(" ")]);
    }
    argv
}

/// `arg` in single quotes for a POSIX shell: a quote inside closes, escapes and reopens.
fn quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(argv: &[&str], cwd: &str) -> Recipe {
        Recipe {
            argv: argv.iter().map(|a| (*a).to_owned()).collect(),
            cwd: cwd.into(),
            launch: Launch::Script,
        }
    }

    const HOSTILE: &str = r"x\'; touch /tmp/pwn; ' $(id) `id` it's";

    fn args_recipe() -> Recipe {
        Recipe {
            launch: Launch::Args,
            ..recipe(&["/opt/bin/claude", "--", HOSTILE], "/x")
        }
    }

    #[test]
    fn args_go_to_a_posix_shell_as_positional_parameters() {
        for shell in [
            "/bin/zsh",
            "/bin/bash",
            "/bin/sh",
            "/usr/local/bin/dash",
            "/bin/ksh",
        ] {
            let name = shell_name(shell);
            assert_eq!(
                launch_argv(shell, &args_recipe()),
                [
                    shell,
                    "-l",
                    "-c",
                    r#"exec "$@""#,
                    name,
                    "/opt/bin/claude",
                    "--",
                    HOSTILE
                ],
                "the script is the constant, the argv follows it untouched"
            );
        }
    }

    #[test]
    fn args_go_to_fish_as_its_argv() {
        assert_eq!(
            launch_argv("/opt/homebrew/bin/fish", &args_recipe()),
            [
                "/opt/homebrew/bin/fish",
                "-l",
                "-c",
                "exec $argv",
                "/opt/bin/claude",
                "--",
                HOSTILE
            ]
        );
    }

    #[test]
    fn args_run_directly_under_an_unknown_shell() {
        assert_eq!(
            launch_argv("/usr/bin/nu", &args_recipe()),
            ["/opt/bin/claude", "--", HOSTILE]
        );
    }

    /// A program that prints its argument count, then each argument on its own line.
    fn printer(dir: &std::path::Path) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("printer");
        std::fs::write(&path, "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    #[test]
    fn a_hostile_argument_reaches_the_program_through_a_real_shell_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let program = printer(dir.path());
        for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
            if !std::path::Path::new(shell).exists() {
                continue;
            }
            let r = Recipe {
                launch: Launch::Args,
                ..recipe(&[&program, "--", HOSTILE], "/x")
            };
            let mut argv = launch_argv(shell, &r);
            assert_eq!(argv[3], POSIX_EXEC);
            // No login: the owner's profile stays out of the test.
            argv.remove(1);
            let out = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .env("HOME", dir.path())
                .env("ZDOTDIR", dir.path())
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                format!("2\n--\n{HOSTILE}\n"),
                "{shell}: `--`, then the argument as given"
            );
        }
    }

    #[test]
    fn an_old_recipe_without_the_field_still_reads() {
        let old: Recipe = serde_json::from_str(r#"{"argv":["htop"],"cwd":"/x"}"#).unwrap();
        assert_eq!(old.launch, Launch::Script);
    }

    #[test]
    fn a_shell_recipe_runs_a_login_shell() {
        assert_eq!(
            launch_argv("/bin/zsh", &recipe(&[], "/x")),
            ["/bin/zsh", "-l"]
        );
    }

    #[test]
    fn a_program_runs_through_the_login_shell() {
        assert_eq!(
            launch_argv("/bin/zsh", &recipe(&["htop", "-d", "10"], "/x")),
            ["/bin/zsh", "-l", "-c", "'htop' '-d' '10'"]
        );
    }

    #[test]
    fn a_quote_in_an_argument_survives() {
        assert_eq!(
            launch_argv("/bin/zsh", &recipe(&["echo", "it's"], "/x"))[3],
            r"'echo' 'it'\''s'"
        );
    }
}
