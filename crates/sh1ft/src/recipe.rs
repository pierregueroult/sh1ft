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
}

/// The argv that runs `recipe`: through the login shell, so the user's `PATH` applies.
pub fn launch_argv(shell: &str, recipe: &Recipe) -> Vec<String> {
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
        }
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
