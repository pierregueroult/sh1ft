//! The command line: `sh1ft <command> [options]`, see [`USAGE`] and [`BROWSER_USAGE`].

use std::path::{Path, PathBuf};

use sh1ft_api::{BROWSER_TIMEOUT_MAX_MS, BrowserCommand, CONSOLE_LEVELS};

/// What the command line asks for. `json` prints the raw result. `child` is a child terminal's
/// address (`t4`) or name, as the app resolves it.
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
    /// `cwd` as typed: the caller resolves it against the current folder.
    Run {
        argv: Vec<String>,
        name: Option<String>,
        pane: bool,
        rm: bool,
        outlive: bool,
        cwd: Option<String>,
        wait: bool,
        json: bool,
    },
    Ls {
        json: bool,
    },
    Read {
        child: String,
        lines: u32,
        json: bool,
    },
    Wait {
        child: String,
        json: bool,
    },
    Send {
        child: String,
        text: String,
        json: bool,
    },
    Interrupt {
        child: String,
        json: bool,
    },
    Stop {
        child: String,
        json: bool,
    },
    /// A command on this pane's task's browser; `Help` is printed without the app.
    Browser {
        command: BrowserCommand,
        intent: Option<String>,
        timeout_ms: Option<u64>,
        json: bool,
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
  run [--name N] [--pane] [--rm] [--outlive] [--cwd DIR] [--wait] -- <program> [args...]
                             start a child terminal of this pane; --pane opens it beside,
                             --rm removes it once it ends, --outlive keeps it after this
                             pane's program, --wait prints its output once it stops working
  ls                         this pane's descendants: address, name, kind, state, exit code
  read <child> [--lines N]   a child's screen and N lines of history (200)
  wait <child>               wait until a child stops working, then print its screen;
                             exits with the child's code when its program ended
  send <child> <text>        type text into a child and press Enter; quote the text,
                             it is one argument
  interrupt <child>          stop a child's current turn
  stop <child>               end a child
  context [--agent A]        what agents in sh1ft should know (run by their hooks)
  browser <command>          drive this task's browser: 'sh1ft browser help' lists the commands
  help                       this text

<child> is an address (t4) or the name given to run
every command but context takes --json to print the raw result
";

/// The text `sh1ft browser help` prints, without calling the app.
pub const BROWSER_USAGE: &str = "\
usage: sh1ft browser <command> [options]

Drives the headless browser of this pane's task: one per task, shared by its panes, started by
the first command and ended when the task closes.

commands:
  open [url]                 start the browser if needed, then go to url
  goto <url>                 go to url: a refused connection is retried for 30 s (a dev server
                             still starting), then the command waits for the page to load
  reload                     reload the page
  go-back                    go back one page in the history
  go-forward                 go forward one page in the history
  snapshot [target] [--depth N] [--filename F]
                             the page as an accessibility tree, each element with a ref (e5),
                             or the part under target; N levels deep; the whole of it is also
                             written to a file (--filename, else the task's files folder)
  find <text>                the lines of a snapshot that hold text, with their parents
  console [level] [--all] [--clear]
                             the console since the last navigation (--all: since the browser
                             started), at level or above: error, warning, info (the default),
                             debug; --clear empties it once printed
  requests [--filter T] [--static] [--all] [--clear]
                             the requests since the last navigation, one line each, numbered;
                             --filter keeps the URLs holding T, --static adds the images,
                             fonts, scripts, styles and media that loaded fine
  request <n>                request n with its headers and bodies; a long or binary response
                             body goes to a file
  eval <js> [target]         the value of js, an expression or a function, in the page; with a
                             target, the function gets that element
  screenshot [target] [--full-page] [--filename F]
                             a PNG of the viewport, of the whole page, or of target's element;
                             without --filename it goes to the task's files folder, outside the
                             repository; a file already at --filename is overwritten
  resize <width> <height>    the viewport's size in CSS pixels (1280 800 to start)
  close                      end the browser and delete its profile
  help                       this text

a target is one of:
  e5, f1e4                   a ref from the latest snapshot
  getByRole('button', { name: 'Save' })
                             a locator: getByRole, getByText, getByLabel, getByPlaceholder,
                             getByAltText, getByTitle, getByTestId, then .first(), .last(),
                             .nth(n), .locator('<css>')
  #save, form button         a CSS selector, anything else

every command takes:
  --intent \"<sentence>\"      what you are trying to do, shown to the owner over the page
  --timeout <ms>             how long to wait on the page (10000; open and goto add 30 s)
  --json                     print the raw result

It prints 'Page: <url> - <title>', then what the command read, then 'File: <path>' when it
wrote a file, then 'New since last command: ...' when the page logged errors or failed
requests since the task's previous command. It exits 0 on success, 1 with the reason on
stderr: owner_has_control while the owner has taken control (reading still works, eval and
navigation wait), stale_ref with a new snapshot when a ref is gone, no_match, strict_mode
with the elements matched, eval_error, unknown_request, no_browser before any page was opened
or after a close, browser_closed when the browser ended under the command.
";

/// How many lines of history `read` asks for without `--lines`.
const DEFAULT_LINES: u32 = 200;

/// What a command accepts after its name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Hello,
    Diff,
    MrOpen,
    Context,
    Run,
    Ls,
    Read,
    Wait,
    Send,
    Interrupt,
    Stop,
}

impl Verb {
    /// The words it takes besides options.
    fn operands(self) -> &'static [&'static str] {
        match self {
            Verb::Hello | Verb::Diff | Verb::MrOpen | Verb::Context | Verb::Run | Verb::Ls => &[],
            Verb::Read | Verb::Wait | Verb::Interrupt | Verb::Stop => &["child"],
            Verb::Send => &["child", "text"],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Verb::Hello => "hello",
            Verb::Diff => "diff",
            Verb::MrOpen => "mr open",
            Verb::Context => "context",
            Verb::Run => "run",
            Verb::Ls => "ls",
            Verb::Read => "read",
            Verb::Wait => "wait",
            Verb::Send => "send",
            Verb::Interrupt => "interrupt",
            Verb::Stop => "stop",
        }
    }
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
    name: Option<String>,
    pane: bool,
    rm: bool,
    outlive: bool,
    cwd: Option<String>,
    wait: bool,
    lines: Option<String>,
    /// The words that are not options, in order.
    operands: Vec<String>,
    /// `run`'s program and its arguments, everything after `--`.
    argv: Vec<String>,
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
        Some("run") => Verb::Run,
        Some("ls") => Verb::Ls,
        Some("read") => Verb::Read,
        Some("wait") => Verb::Wait,
        Some("send") => Verb::Send,
        Some("interrupt") => Verb::Interrupt,
        Some("stop") => Verb::Stop,
        Some("browser") => return browser(rest),
        Some(other) => return Err(format!("unknown command '{other}'")),
    };
    let mut options = Options::default();
    while let Some(arg) = rest.next() {
        if matches!(arg, "--help" | "-h") {
            return Ok(Command::Help);
        }
        // Past `--` nothing is an option: `run`'s program, or words that start with `--`.
        if arg == "--" {
            let after = rest.by_ref().map(str::to_owned);
            if verb == Verb::Run {
                options.argv.extend(after);
            } else {
                options.operands.extend(after);
            }
            break;
        }
        let Some(flag) = arg.strip_prefix("--") else {
            options.operands.push(arg.to_owned());
            continue;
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
            (Verb::Run, "name") => value(&mut options.name, name, inline, &mut rest)?,
            (Verb::Run, "pane") => switch(&mut options.pane, arg, inline)?,
            (Verb::Run, "rm") => switch(&mut options.rm, arg, inline)?,
            (Verb::Run, "outlive") => switch(&mut options.outlive, arg, inline)?,
            (Verb::Run, "cwd") => value(&mut options.cwd, name, inline, &mut rest)?,
            (Verb::Run, "wait") => switch(&mut options.wait, arg, inline)?,
            (Verb::Read, "lines") => value(&mut options.lines, name, inline, &mut rest)?,
            _ => return Err(format!("unknown option '--{name}'")),
        }
    }
    command_of(verb, options)
}

/// The command once every argument is read.
fn command_of(verb: Verb, options: Options) -> Result<Command, String> {
    let wanted = verb.operands();
    if let Some(stray) = options.operands.get(wanted.len()) {
        return Err(match verb {
            Verb::Run => format!("unexpected argument '{stray}': the program goes after '--'"),
            _ => format!("unexpected argument '{stray}'"),
        });
    }
    if let Some(missing) = wanted.get(options.operands.len()) {
        return Err(format!("{} needs a {missing}", verb.name()));
    }
    if let Some(agent) = options.agent.as_deref()
        && !CONTEXT_AGENTS.contains(&agent)
    {
        return Err(format!("unknown agent '{agent}': try claude or codex"));
    }
    let json = options.json;
    let mut operands = options.operands.into_iter();
    let mut operand = || operands.next().unwrap_or_default();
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
        Verb::Run => {
            if options.argv.is_empty() {
                return Err("run needs a program after '--'".to_owned());
            }
            Command::Run {
                argv: options.argv,
                name: options.name,
                pane: options.pane,
                rm: options.rm,
                outlive: options.outlive,
                cwd: options.cwd,
                wait: options.wait,
                json,
            }
        }
        Verb::Ls => Command::Ls { json },
        Verb::Read => Command::Read {
            child: operand(),
            lines: lines(options.lines.as_deref())?,
            json,
        },
        Verb::Wait => Command::Wait {
            child: operand(),
            json,
        },
        Verb::Send => Command::Send {
            child: operand(),
            text: operand(),
            json,
        },
        Verb::Interrupt => Command::Interrupt {
            child: operand(),
            json,
        },
        Verb::Stop => Command::Stop {
            child: operand(),
            json,
        },
    })
}

/// The browser's commands, by the word that names them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BrowserVerb {
    Open,
    Goto,
    Reload,
    GoBack,
    GoForward,
    Close,
    Screenshot,
    Resize,
    Snapshot,
    Find,
    Console,
    Requests,
    Request,
    Eval,
}

impl BrowserVerb {
    fn of(word: &str) -> Option<BrowserVerb> {
        Some(match word {
            "open" => BrowserVerb::Open,
            "goto" => BrowserVerb::Goto,
            "reload" => BrowserVerb::Reload,
            "go-back" => BrowserVerb::GoBack,
            "go-forward" => BrowserVerb::GoForward,
            "close" => BrowserVerb::Close,
            "screenshot" => BrowserVerb::Screenshot,
            "resize" => BrowserVerb::Resize,
            "snapshot" => BrowserVerb::Snapshot,
            "find" => BrowserVerb::Find,
            "console" => BrowserVerb::Console,
            "requests" => BrowserVerb::Requests,
            "request" => BrowserVerb::Request,
            "eval" => BrowserVerb::Eval,
            _ => return None,
        })
    }

    /// The words it takes besides options: `(required, optional)`.
    fn operands(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            BrowserVerb::Open => (&[], &["url"]),
            BrowserVerb::Goto => (&["url"], &[]),
            BrowserVerb::Resize => (&["width", "height"], &[]),
            BrowserVerb::Screenshot | BrowserVerb::Snapshot => (&[], &["target"]),
            BrowserVerb::Find => (&["text"], &[]),
            BrowserVerb::Console => (&[], &["level"]),
            BrowserVerb::Request => (&["request number"], &[]),
            BrowserVerb::Eval => (&["script"], &["target"]),
            _ => (&[], &[]),
        }
    }
}

/// The options of a browser command seen so far.
#[derive(Default)]
struct BrowserOptions {
    json: bool,
    intent: Option<String>,
    timeout: Option<String>,
    full_page: bool,
    filename: Option<String>,
    depth: Option<String>,
    filter: Option<String>,
    static_too: bool,
    all: bool,
    clear: bool,
    operands: Vec<String>,
}

/// `sh1ft browser <command> [options]`, the words after `browser`.
fn browser<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let help = || Command::Browser {
        command: BrowserCommand::Help,
        intent: None,
        timeout_ms: None,
        json: false,
    };
    let verb = match rest.next() {
        Some("help" | "--help" | "-h") => return Ok(help()),
        Some(word) if !word.starts_with('-') => BrowserVerb::of(word)
            .ok_or_else(|| format!("unknown browser command '{word}': try 'sh1ft browser help'"))?,
        _ => return Err("browser needs a command: try 'sh1ft browser help'".to_owned()),
    };
    let mut options = BrowserOptions::default();
    while let Some(arg) = rest.next() {
        if matches!(arg, "--help" | "-h") {
            return Ok(help());
        }
        if arg == "--" {
            options.operands.extend(rest.by_ref().map(str::to_owned));
            break;
        }
        let Some(flag) = arg.strip_prefix("--") else {
            options.operands.push(arg.to_owned());
            continue;
        };
        let (name, inline) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (flag, None),
        };
        match (verb, name) {
            (_, "json") => switch(&mut options.json, arg, inline)?,
            (_, "intent") => value(&mut options.intent, name, inline, &mut rest)?,
            (_, "timeout") => value(&mut options.timeout, name, inline, &mut rest)?,
            (BrowserVerb::Screenshot, "full-page") => {
                switch(&mut options.full_page, arg, inline)?;
            }
            (BrowserVerb::Screenshot | BrowserVerb::Snapshot, "filename") => {
                value(&mut options.filename, name, inline, &mut rest)?;
            }
            (BrowserVerb::Snapshot, "depth") => {
                value(&mut options.depth, name, inline, &mut rest)?;
            }
            (BrowserVerb::Requests, "filter") => {
                value(&mut options.filter, name, inline, &mut rest)?;
            }
            (BrowserVerb::Requests, "static") => switch(&mut options.static_too, arg, inline)?,
            (BrowserVerb::Console | BrowserVerb::Requests, "all") => {
                switch(&mut options.all, arg, inline)?;
            }
            (BrowserVerb::Console | BrowserVerb::Requests, "clear") => {
                switch(&mut options.clear, arg, inline)?;
            }
            _ => return Err(format!("unknown option '--{name}'")),
        }
    }
    browser_command(verb, options)
}

/// The browser command once every argument is read.
fn browser_command(verb: BrowserVerb, options: BrowserOptions) -> Result<Command, String> {
    let (required, optional) = verb.operands();
    if let Some(stray) = options.operands.get(required.len() + optional.len()) {
        return Err(format!("unexpected argument '{stray}'"));
    }
    if let Some(missing) = required.get(options.operands.len()) {
        return Err(format!("browser needs a {missing}"));
    }
    let timeout_ms = options.timeout.as_deref().map(timeout).transpose()?;
    let filename = options.filename.as_deref().map(absolute).transpose()?;
    let mut operands = options.operands.into_iter();
    let command = match verb {
        BrowserVerb::Open => BrowserCommand::Open {
            url: operands.next(),
        },
        BrowserVerb::Goto => BrowserCommand::Goto {
            url: operands.next().unwrap_or_default(),
        },
        BrowserVerb::Reload => BrowserCommand::Reload,
        BrowserVerb::GoBack => BrowserCommand::GoBack,
        BrowserVerb::GoForward => BrowserCommand::GoForward,
        BrowserVerb::Close => BrowserCommand::Close,
        BrowserVerb::Screenshot => {
            let target = operands.next();
            if options.full_page && target.is_some() {
                return Err("'--full-page' captures the page, not a target".to_owned());
            }
            BrowserCommand::Screenshot {
                full_page: options.full_page,
                filename,
                target,
            }
        }
        BrowserVerb::Snapshot => BrowserCommand::Snapshot {
            target: operands.next(),
            depth: options.depth.as_deref().map(depth).transpose()?,
            filename,
        },
        BrowserVerb::Find => BrowserCommand::Find {
            text: operands.next().unwrap_or_default(),
        },
        BrowserVerb::Console => BrowserCommand::Console {
            level: operands.next().map(level).transpose()?,
            all: options.all,
            clear: options.clear,
        },
        BrowserVerb::Requests => BrowserCommand::Requests {
            filter: options.filter,
            static_too: options.static_too,
            all: options.all,
            clear: options.clear,
        },
        BrowserVerb::Request => BrowserCommand::Request {
            n: request_number(operands.next().as_deref())?,
        },
        BrowserVerb::Eval => BrowserCommand::Eval {
            js: operands.next().unwrap_or_default(),
            target: operands.next(),
        },
        BrowserVerb::Resize => BrowserCommand::Resize {
            width: pixels("width", operands.next().as_deref())?,
            height: pixels("height", operands.next().as_deref())?,
        },
    };
    Ok(Command::Browser {
        command,
        intent: options.intent,
        timeout_ms,
        json: options.json,
    })
}

/// `--timeout`, in milliseconds, from 1 to [`BROWSER_TIMEOUT_MAX_MS`].
fn timeout(given: &str) -> Result<u64, String> {
    match given.parse::<u64>() {
        Ok(ms) if (1..=BROWSER_TIMEOUT_MAX_MS).contains(&ms) => Ok(ms),
        _ => Err(format!(
            "'--timeout' takes milliseconds from 1 to {BROWSER_TIMEOUT_MAX_MS}, not '{given}'"
        )),
    }
}

/// `--depth`, a whole number of levels.
fn depth(given: &str) -> Result<u32, String> {
    given
        .parse()
        .map_err(|_| format!("'--depth' takes a whole number of levels, not '{given}'"))
}

/// A console level, one of [`CONSOLE_LEVELS`].
fn level(given: String) -> Result<String, String> {
    if CONSOLE_LEVELS.contains(&given.as_str()) {
        Ok(given)
    } else {
        Err(format!(
            "the level is one of {}, not '{given}'",
            CONSOLE_LEVELS.join(", ")
        ))
    }
}

/// The number `requests` printed before a request.
fn request_number(given: Option<&str>) -> Result<u64, String> {
    let given = given.unwrap_or_default();
    given
        .parse()
        .map_err(|_| format!("request takes the number 'requests' printed, not '{given}'"))
}

/// A size in CSS pixels, a whole number.
fn pixels(what: &str, given: Option<&str>) -> Result<u32, String> {
    let given = given.unwrap_or_default();
    given
        .parse()
        .map_err(|_| format!("the {what} is a whole number of pixels, not '{given}'"))
}

/// `path` against the current folder, as the app needs it.
fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(Path::new(path))
        .map_err(|e| format!("cannot resolve '{path}' against the current folder: {e}"))
}

/// `--lines`, a whole number, or the default.
fn lines(given: Option<&str>) -> Result<u32, String> {
    given.map_or(Ok(DEFAULT_LINES), |n| {
        n.parse()
            .map_err(|_| format!("'--lines' takes a whole number, not '{n}'"))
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
        // Under the child commands' rules: no word but its options, even past `--`.
        assert!(parsed(&["context", "claude"]).is_err(), "no operand");
        assert!(
            parsed(&["context", "--", "claude"]).is_err(),
            "no operand past --"
        );
        assert!(USAGE.lines().any(|l| l.trim_start().starts_with("context")));
    }

    #[test]
    fn run_takes_its_program_after_the_double_dash() {
        assert_eq!(
            parsed(&["run", "--pane", "--name", "web", "--", "pnpm", "dev"]),
            Ok(Command::Run {
                argv: vec!["pnpm".into(), "dev".into()],
                name: Some("web".into()),
                pane: true,
                rm: false,
                outlive: false,
                cwd: None,
                wait: false,
                json: false
            })
        );
    }

    #[test]
    fn run_without_a_program_is_a_usage_error() {
        assert!(parsed(&["run"]).is_err());
        assert!(parsed(&["run", "--pane", "--"]).is_err());
        assert!(
            parsed(&["run", "pnpm", "dev"]).is_err(),
            "the program goes after --"
        );
    }

    #[test]
    fn send_takes_the_child_then_the_text() {
        assert_eq!(
            parsed(&["send", "t4", "go on"]),
            Ok(Command::Send {
                child: "t4".into(),
                text: "go on".into(),
                json: false
            })
        );
    }

    #[test]
    fn child_commands() {
        assert_eq!(parsed(&["ls", "--json"]), Ok(Command::Ls { json: true }));
        assert_eq!(
            parsed(&["read", "web"]),
            Ok(Command::Read {
                child: "web".into(),
                lines: 200,
                json: false
            })
        );
        assert_eq!(
            parsed(&["read", "--lines=20", "t4"]),
            Ok(Command::Read {
                child: "t4".into(),
                lines: 20,
                json: false
            })
        );
        assert!(parsed(&["read", "t4", "--lines", "many"]).is_err());
        assert!(parsed(&["wait"]).unwrap_err().contains("child"));
        assert!(
            parsed(&["stop", "t4", "t5"]).is_err(),
            "one child at a time"
        );
        assert!(parsed(&["send", "t4"]).unwrap_err().contains("text"));
        // Past `--`, a text that looks like an option is still the text.
        assert_eq!(
            parsed(&["send", "t4", "--", "--help"]),
            Ok(Command::Send {
                child: "t4".into(),
                text: "--help".into(),
                json: false
            })
        );
        // And the program's own options are its own.
        assert_eq!(
            parsed(&["run", "--wait", "--cwd", "web", "--", "ls", "-h", "--json"]),
            Ok(Command::Run {
                argv: vec!["ls".into(), "-h".into(), "--json".into()],
                name: None,
                pane: false,
                rm: false,
                outlive: false,
                cwd: Some("web".into()),
                wait: true,
                json: false
            })
        );
        assert!(
            parsed(&["ls", "--lines", "3"]).is_err(),
            "--lines is read's"
        );
    }

    #[test]
    fn usage_lists_the_child_commands() {
        for command in ["run", "ls", "read", "wait", "send", "interrupt", "stop"] {
            assert!(
                USAGE.lines().any(|l| l.trim_start().starts_with(command)),
                "{command}"
            );
        }
    }

    fn browser(command: BrowserCommand) -> Command {
        Command::Browser {
            command,
            intent: None,
            timeout_ms: None,
            json: false,
        }
    }

    #[test]
    fn browser_goto_takes_a_url() {
        let url = "http://localhost:3000/chambres";
        assert_eq!(
            parsed(&["browser", "goto", url]),
            Ok(browser(BrowserCommand::Goto { url: url.into() }))
        );
        assert!(parsed(&["browser", "goto"]).unwrap_err().contains("url"));
        assert!(parsed(&["browser", "goto", url, url]).is_err(), "one url");
        assert_eq!(
            parsed(&["browser", "open"]),
            Ok(browser(BrowserCommand::Open { url: None }))
        );
        assert_eq!(
            parsed(&["browser", "open", url]),
            Ok(browser(BrowserCommand::Open {
                url: Some(url.into())
            }))
        );
        assert_eq!(
            parsed(&["browser", "go-back"]),
            Ok(browser(BrowserCommand::GoBack))
        );
        assert_eq!(
            parsed(&["browser", "go-forward"]),
            Ok(browser(BrowserCommand::GoForward))
        );
        assert_eq!(
            parsed(&["browser", "reload"]),
            Ok(browser(BrowserCommand::Reload))
        );
        assert_eq!(
            parsed(&["browser", "close"]),
            Ok(browser(BrowserCommand::Close))
        );
        assert_eq!(
            parsed(&["browser", "resize", "390", "844"]),
            Ok(browser(BrowserCommand::Resize {
                width: 390,
                height: 844
            }))
        );
        assert!(parsed(&["browser", "resize", "390"]).is_err());
        assert!(parsed(&["browser", "resize", "wide", "844"]).is_err());
        assert!(parsed(&["browser", "reload", "now"]).is_err(), "no operand");
        assert!(
            parsed(&["browser", "click", "e31"])
                .unwrap_err()
                .contains("click")
        );
    }

    #[test]
    fn browser_screenshot_flags() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            parsed(&[
                "browser",
                "screenshot",
                "--full-page",
                "--filename",
                "shot.png"
            ]),
            Ok(browser(BrowserCommand::Screenshot {
                full_page: true,
                filename: Some(cwd.join("shot.png")),
                target: None,
            }))
        );
        assert_eq!(
            parsed(&["browser", "screenshot", "--filename=/r/shot.png"]),
            Ok(browser(BrowserCommand::Screenshot {
                full_page: false,
                filename: Some("/r/shot.png".into()),
                target: None,
            }))
        );
        assert_eq!(
            parsed(&["browser", "screenshot"]),
            Ok(browser(BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: None,
            }))
        );
        assert!(
            parsed(&["browser", "goto", "x", "--full-page"]).is_err(),
            "--full-page is screenshot's"
        );
        assert!(parsed(&["browser", "screenshot", "--filename"]).is_err());
    }

    #[test]
    fn intent_and_timeout_parse_on_every_command() {
        let lines: [&[&str]; 15] = [
            &["open"],
            &["goto", "http://localhost:3000/"],
            &["reload"],
            &["go-back"],
            &["go-forward"],
            &["close"],
            &["screenshot"],
            &["resize", "800", "600"],
            &["snapshot"],
            &["find", "Réserver"],
            &["console"],
            &["requests"],
            &["request", "3"],
            &["eval", "document.title"],
            &["screenshot", "e5"],
        ];
        for line in lines {
            let mut args = vec!["browser"];
            args.extend_from_slice(line);
            args.extend([
                "--intent",
                "valide avec le compte démo",
                "--timeout=2500",
                "--json",
            ]);
            let Ok(Command::Browser {
                intent,
                timeout_ms,
                json,
                ..
            }) = parsed(&args)
            else {
                panic!("{line:?} did not parse");
            };
            assert_eq!(
                intent.as_deref(),
                Some("valide avec le compte démo"),
                "{line:?}"
            );
            assert_eq!(timeout_ms, Some(2500), "{line:?}");
            assert!(json, "{line:?}");
        }
        assert!(parsed(&["browser", "reload", "--timeout", "soon"]).is_err());
        assert!(parsed(&["browser", "reload", "--timeout", "0"]).is_err());
        assert!(parsed(&["browser", "reload", "--timeout", "600001"]).is_err());
        assert!(parsed(&["browser", "reload", "--intent"]).is_err());
        assert!(
            parsed(&["diff", "--intent", "x"]).is_err(),
            "--intent is the browser's"
        );
    }

    #[test]
    fn snapshot_takes_a_target_and_depth() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            parsed(&["browser", "snapshot"]),
            Ok(browser(BrowserCommand::Snapshot {
                target: None,
                depth: None,
                filename: None,
            }))
        );
        assert_eq!(
            parsed(&[
                "browser",
                "snapshot",
                "getByRole('dialog')",
                "--depth",
                "3",
                "--filename=page.yml"
            ]),
            Ok(browser(BrowserCommand::Snapshot {
                target: Some("getByRole('dialog')".into()),
                depth: Some(3),
                filename: Some(cwd.join("page.yml")),
            }))
        );
        assert!(parsed(&["browser", "snapshot", "--depth", "deep"]).is_err());
        assert!(parsed(&["browser", "snapshot", "--depth", "-1"]).is_err());
        assert!(parsed(&["browser", "snapshot", "e1", "e2"]).is_err());
        assert!(
            parsed(&["browser", "find", "x", "--depth", "2"]).is_err(),
            "--depth is snapshot's"
        );
        assert_eq!(
            parsed(&["browser", "find", "Hôtel Brumelonde"]),
            Ok(browser(BrowserCommand::Find {
                text: "Hôtel Brumelonde".into()
            }))
        );
        assert!(parsed(&["browser", "find"]).is_err(), "find needs a text");
    }

    #[test]
    fn console_level_and_flags() {
        assert_eq!(
            parsed(&["browser", "console"]),
            Ok(browser(BrowserCommand::Console {
                level: None,
                all: false,
                clear: false,
            }))
        );
        assert_eq!(
            parsed(&["browser", "console", "error", "--all", "--clear"]),
            Ok(browser(BrowserCommand::Console {
                level: Some("error".into()),
                all: true,
                clear: true,
            }))
        );
        for level in ["error", "warning", "info", "debug"] {
            assert!(parsed(&["browser", "console", level]).is_ok(), "{level}");
        }
        let error = parsed(&["browser", "console", "fatal"]).unwrap_err();
        assert!(error.contains("error, warning, info, debug"), "{error}");
        assert!(parsed(&["browser", "console", "--static"]).is_err());
    }

    #[test]
    fn requests_flags() {
        assert_eq!(
            parsed(&["browser", "requests"]),
            Ok(browser(BrowserCommand::Requests {
                filter: None,
                static_too: false,
                all: false,
                clear: false,
            }))
        );
        assert_eq!(
            parsed(&[
                "browser", "requests", "--filter", "/api/", "--static", "--all", "--clear"
            ]),
            Ok(browser(BrowserCommand::Requests {
                filter: Some("/api/".into()),
                static_too: true,
                all: true,
                clear: true,
            }))
        );
        assert!(
            parsed(&["browser", "requests", "api"]).is_err(),
            "no operand"
        );
        assert!(parsed(&["browser", "requests", "--filter"]).is_err());
    }

    #[test]
    fn request_needs_a_number() {
        assert_eq!(
            parsed(&["browser", "request", "12"]),
            Ok(browser(BrowserCommand::Request { n: 12 }))
        );
        assert!(parsed(&["browser", "request"]).is_err());
        assert!(parsed(&["browser", "request", "douze"]).is_err());
        assert!(parsed(&["browser", "request", "-1"]).is_err());
        assert!(parsed(&["browser", "request", "1", "2"]).is_err());
    }

    #[test]
    fn eval_takes_js_then_a_target() {
        assert_eq!(
            parsed(&["browser", "eval", "document.title"]),
            Ok(browser(BrowserCommand::Eval {
                js: "document.title".into(),
                target: None,
            }))
        );
        assert_eq!(
            parsed(&["browser", "eval", "el => el.value", "e12"]),
            Ok(browser(BrowserCommand::Eval {
                js: "el => el.value".into(),
                target: Some("e12".into()),
            }))
        );
        assert_eq!(
            parsed(&["browser", "eval", "--", "--x", "e1"]),
            Ok(browser(BrowserCommand::Eval {
                js: "--x".into(),
                target: Some("e1".into()),
            }))
        );
        assert!(parsed(&["browser", "eval"]).is_err(), "eval needs js");
    }

    #[test]
    fn screenshot_full_page_with_a_target_is_refused() {
        assert_eq!(
            parsed(&["browser", "screenshot", "e5"]),
            Ok(browser(BrowserCommand::Screenshot {
                full_page: false,
                filename: None,
                target: Some("e5".into()),
            }))
        );
        let error = parsed(&["browser", "screenshot", "e5", "--full-page"]).unwrap_err();
        assert!(error.contains("--full-page"), "{error}");
    }

    #[test]
    fn browser_without_command_is_a_usage_error() {
        assert!(parsed(&["browser"]).unwrap_err().contains("browser help"));
        assert!(parsed(&["browser", "--json"]).is_err());
    }

    #[test]
    fn browser_help_is_the_browser_reference() {
        assert_eq!(
            parsed(&["browser", "help"]),
            Ok(browser(BrowserCommand::Help))
        );
        assert_eq!(
            parsed(&["browser", "goto", "--help"]),
            Ok(browser(BrowserCommand::Help))
        );
        for command in [
            "open",
            "goto",
            "reload",
            "go-back",
            "go-forward",
            "close",
            "screenshot",
            "resize",
            "snapshot",
            "find",
            "console",
            "requests",
            "request",
            "eval",
        ] {
            assert!(
                BROWSER_USAGE
                    .lines()
                    .any(|l| l.trim_start().starts_with(command)),
                "{command}"
            );
        }
        assert!(USAGE.lines().any(|l| l.trim_start().starts_with("browser")));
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
