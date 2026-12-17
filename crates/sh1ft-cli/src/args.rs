//! The command line: `sh1ft <hello|diff|mr open|context|help> [options]`.

/// What the command line asks for. `json` prints the raw result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Hello {
        json: bool,
    },
    Diff {
        print: bool,
        json: bool,
    },
    MrOpen {
        title: Option<String>,
        description: Option<String>,
        draft: bool,
        json: bool,
    },
    /// What agents in sh1ft should know; `agent` is `claude` or `codex`.
    Context {
        agent: Option<String>,
    },
    Help,
}

/// The agents `context --agent` accepts.
const CONTEXT_AGENTS: [&str; 2] = ["claude", "codex"];

/// The text `sh1ft help` prints.
pub const USAGE: &str = "\
usage: sh1ft <command> [options]

commands:
  hello                      check the link with sh1ft
  diff [--print]             open the diff of this pane's task beside it; --print writes it here
  mr open [--title T] [--description D] [--draft]
                             push the branch and open its merge request
  context [--agent A]        what agents in sh1ft should know (run by their hooks)
  help                       this text

every command but context takes --json to print the raw result
";

/// What a command accepts after its name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Hello,
    Diff,
    MrOpen,
    Context,
}

/// The options seen so far.
#[derive(Default)]
struct Options {
    json: bool,
    print: bool,
    draft: bool,
    title: Option<String>,
    description: Option<String>,
    agent: Option<String>,
}

/// The arguments after the program's name.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut rest = args.iter().map(String::as_str);
    let verb = match rest.next() {
        None | Some("help" | "--help" | "-h") => return Ok(Command::Help),
        Some("hello") => Verb::Hello,
        Some("diff") => Verb::Diff,
        Some("context") => Verb::Context,
        Some("mr") => match rest.next() {
            Some("open") => Verb::MrOpen,
            Some(other) => return Err(format!("unknown mr command '{other}': try 'mr open'")),
            None => return Err("mr needs a command: try 'mr open'".to_owned()),
        },
        Some(other) => return Err(format!("unknown command '{other}'")),
    };
    let mut options = Options::default();
    while let Some(arg) = rest.next() {
        if matches!(arg, "--help" | "-h") {
            return Ok(Command::Help);
        }
        let Some(flag) = arg.strip_prefix("--") else {
            return Err(format!("unexpected argument '{arg}'"));
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (flag, None),
        };
        match (verb, name) {
            (Verb::Context, "agent") => value(&mut options.agent, name, inline, &mut rest)?,
            (Verb::Context, _) => return Err(format!("unknown option '--{name}'")),
            (_, "json") => switch(&mut options.json, arg, inline)?,
            (Verb::Diff, "print") => switch(&mut options.print, arg, inline)?,
            (Verb::MrOpen, "draft") => switch(&mut options.draft, arg, inline)?,
            (Verb::MrOpen, "title") => value(&mut options.title, name, inline, &mut rest)?,
            (Verb::MrOpen, "description") => {
                value(&mut options.description, name, inline, &mut rest)?;
            }
            _ => return Err(format!("unknown option '--{name}'")),
        }
    }
    if let Some(agent) = options.agent.as_deref()
        && !CONTEXT_AGENTS.contains(&agent)
    {
        return Err(format!("unknown agent '{agent}': try claude or codex"));
    }
    let json = options.json;
    Ok(match verb {
        Verb::Context => Command::Context {
            agent: options.agent,
        },
        Verb::Hello => Command::Hello { json },
        Verb::Diff => Command::Diff {
            print: options.print,
            json,
        },
        Verb::MrOpen => Command::MrOpen {
            title: options.title,
            description: options.description,
            draft: options.draft,
            json,
        },
    })
}

/// Sets a switch, refusing a value or a second time.
fn switch(slot: &mut bool, arg: &str, inline: Option<&str>) -> Result<(), String> {
    if inline.is_some() {
        return Err(format!("'{arg}' takes no value"));
    }
    if *slot {
        return Err(format!("'{arg}' given twice"));
    }
    *slot = true;
    Ok(())
}

/// Sets an option's value, `--name=value` or `--name value`, refusing a second time.
fn value<'a>(
    slot: &mut Option<String>,
    name: &str,
    inline: Option<&str>,
    rest: &mut impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("'--{name}' given twice"));
    }
    let value = inline
        .or_else(|| rest.next())
        .ok_or_else(|| format!("'--{name}' needs a value"))?;
    *slot = Some(value.to_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &[&str]) -> Result<Command, String> {
        let args: Vec<String> = line.iter().map(|s| (*s).to_owned()).collect();
        parse(&args)
    }

    #[test]
    fn hello() {
        assert_eq!(parsed(&["hello"]), Ok(Command::Hello { json: false }));
        assert_eq!(
            parsed(&["hello", "--json"]),
            Ok(Command::Hello { json: true })
        );
    }

    #[test]
    fn diff() {
        assert_eq!(
            parsed(&["diff"]),
            Ok(Command::Diff {
                print: false,
                json: false
            })
        );
        assert_eq!(
            parsed(&["diff", "--print"]),
            Ok(Command::Diff {
                print: true,
                json: false
            })
        );
        assert_eq!(
            parsed(&["diff", "--json", "--print"]),
            Ok(Command::Diff {
                print: true,
                json: true
            })
        );
    }

    #[test]
    fn mr_open() {
        assert_eq!(
            parsed(&["mr", "open"]),
            Ok(Command::MrOpen {
                title: None,
                description: None,
                draft: false,
                json: false
            })
        );
        assert_eq!(
            parsed(&[
                "mr",
                "open",
                "--title",
                "Fix the room list",
                "--description=Spa rooms too",
                "--draft",
                "--json"
            ]),
            Ok(Command::MrOpen {
                title: Some("Fix the room list".into()),
                description: Some("Spa rooms too".into()),
                draft: true,
                json: true
            })
        );
        // A value that looks like an option is still the value.
        assert_eq!(
            parsed(&["mr", "open", "--title", "--draft"]),
            Ok(Command::MrOpen {
                title: Some("--draft".into()),
                description: None,
                draft: false,
                json: false
            })
        );
    }

    #[test]
    fn context() {
        assert_eq!(parsed(&["context"]), Ok(Command::Context { agent: None }));
        assert_eq!(
            parsed(&["context", "--agent", "codex"]),
            Ok(Command::Context {
                agent: Some("codex".into())
            })
        );
        assert_eq!(
            parsed(&["context", "--agent=claude"]),
            Ok(Command::Context {
                agent: Some("claude".into())
            })
        );
        let error = parsed(&["context", "--agent", "vibe"]).unwrap_err();
        assert!(error.contains("unknown agent 'vibe'"), "{error}");
        assert!(parsed(&["context", "--json"]).is_err(), "no JSON form");
        assert!(
            parsed(&["diff", "--agent", "claude"]).is_err(),
            "--agent is context's"
        );
    }

    #[test]
    fn help() {
        assert_eq!(parsed(&[]), Ok(Command::Help));
        assert_eq!(parsed(&["help"]), Ok(Command::Help));
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["-h"]), Ok(Command::Help));
        assert_eq!(parsed(&["diff", "--help"]), Ok(Command::Help));
    }

    #[test]
    fn unknown_flag_is_refused() {
        let error = parsed(&["diff", "--colour"]).unwrap_err();
        assert!(error.contains("--colour"), "{error}");
        assert!(parsed(&["hello", "--print"]).is_err(), "--print is diff's");
        assert!(
            parsed(&["diff", "--title", "x"]).is_err(),
            "--title is mr's"
        );
    }

    #[test]
    fn bad_forms_are_refused() {
        assert!(parsed(&["deploy"]).unwrap_err().contains("deploy"));
        assert!(parsed(&["mr"]).is_err(), "mr needs open");
        assert!(parsed(&["mr", "close"]).is_err());
        assert!(
            parsed(&["mr", "open", "--title"]).is_err(),
            "a missing value"
        );
        assert!(parsed(&["diff", "extra"]).is_err(), "a stray argument");
        assert!(parsed(&["diff", "--print", "--print"]).is_err(), "twice");
        assert!(
            parsed(&["diff", "--json=yes"]).is_err(),
            "a switch takes no value"
        );
    }
}
