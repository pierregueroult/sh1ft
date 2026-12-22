//! `sh1ft`: the command agents and people run inside sh1ft panes to reach the app's local API.
//!
//! Exit codes: 0 success, 1 refused or failed (`sh1ft: <message> (<code>)` on stderr), 2 usage,
//! 3 not inside a sh1ft pane. `context` never exits 3: outside a pane it prints nothing. A wait
//! (`wait`, `run --wait`) that sees its child's program end exits with the child's code instead.

mod args;
mod output;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use sh1ft_api::{
    BROWSER_START, BrowserCommand, Call, ENV_SOCKET, ENV_TOKEN, PROTOCOL_VERSION, Request,
};

use args::Command;

const REFUSED: u8 = 1;
const USAGE: u8 = 2;
const OUTSIDE_SH1FT: u8 = 3;
/// How much longer than a browser command's budget the command waits for the app's answer.
const BROWSER_MARGIN: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    ExitCode::from(run())
}

fn run() -> u8 {
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect();
    let Ok(args) = args else {
        return usage("arguments must be UTF-8");
    };
    let command = match args::parse(&args) {
        Ok(Command::Help) => return print(args::USAGE),
        Ok(Command::Browser {
            command: BrowserCommand::Help,
            ..
        }) => return print(args::BROWSER_USAGE),
        Ok(Command::Context { .. }) => return context(),
        Ok(command) => command,
        Err(message) => return usage(&message),
    };
    let (Some(socket), Some(token)) = (env(ENV_SOCKET), env(ENV_TOKEN)) else {
        eprintln!("sh1ft: run this inside a sh1ft pane");
        return OUTSIDE_SH1FT;
    };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return refused(&format!("sh1ft: cannot read the current folder: {error}")),
    };
    let request = Request {
        version: PROTOCOL_VERSION,
        token: token.to_string_lossy().into_owned(),
        call: call_of(&command, cwd),
    };
    match sh1ft_api::call(&PathBuf::from(socket), &request, timeout(&request.call)) {
        Ok(response) => match output::render(&command, response) {
            Ok(out) => match print(&out.text) {
                0 => out.code,
                failed => failed,
            },
            Err(message) => refused(&message),
        },
        Err(error) => refused(&format!("sh1ft: {error}")),
    }
}

/// A variable set and not empty.
fn env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

/// The text agents' hooks add to their context, in a pane that can reach sh1ft; elsewhere
/// nothing, so a hook left behind stays silent. Never calls the API: a hook must not wait.
fn context() -> u8 {
    if env(ENV_SOCKET).is_some() && env(ENV_TOKEN).is_some() {
        print(include_str!("context.md"))
    } else {
        0
    }
}

fn call_of(command: &Command, cwd: PathBuf) -> Call {
    match command {
        // Never sent: `Help` and `Context` return before.
        Command::Hello { .. } | Command::Help | Command::Context { .. } => Call::Hello,
        Command::Diff { print: false, .. } => Call::DiffShow { cwd },
        Command::Diff { print: true, .. } => Call::DiffGet { cwd },
        Command::MrOpen {
            title,
            description,
            draft,
            ..
        } => Call::MrOpen {
            cwd,
            title: title.clone(),
            description: description.clone(),
            draft: *draft,
        },
        // `--cwd` relative to the current folder; an absolute one replaces it.
        Command::Run {
            argv,
            name,
            pane,
            rm,
            outlive,
            cwd: dir,
            wait,
            ..
        } => Call::Run {
            cwd: match dir {
                Some(dir) => cwd.join(dir),
                None => cwd,
            },
            argv: argv.clone(),
            name: name.clone(),
            pane: *pane,
            rm: *rm,
            outlive: *outlive,
            wait: *wait,
        },
        Command::Ls { .. } => Call::Ls,
        Command::Read { child, lines, .. } => Call::Read {
            child: child.clone(),
            lines: *lines,
        },
        Command::Wait { child, .. } => Call::Wait {
            child: child.clone(),
        },
        Command::Send { child, text, .. } => Call::Send {
            child: child.clone(),
            text: text.clone(),
        },
        Command::Interrupt { child, .. } => Call::Interrupt {
            child: child.clone(),
        },
        Command::Stop { child, .. } => Call::Stop {
            child: child.clone(),
        },
        Command::Browser {
            command,
            intent,
            timeout_ms,
            ..
        } => Call::Browser {
            command: command.clone(),
            intent: intent.clone(),
            timeout_ms: *timeout_ms,
        },
    }
}

/// How long the app may take: git runs for up to 30 s behind a diff, a push longer.
fn timeout(call: &Call) -> Duration {
    Duration::from_secs(match call {
        Call::Hello => 10,
        Call::DiffShow { .. } | Call::DiffGet { .. } => 45,
        Call::MrOpen { .. } => 180,
        // Past the app's own deadline on a wait, so the app answers first.
        Call::Wait { .. } | Call::Run { wait: true, .. } => 190,
        // The app may take 5 s to find the caller's family, then 10 s to start the child.
        Call::Run { .. } => 20,
        Call::Ls
        | Call::Read { .. }
        | Call::Send { .. }
        | Call::Interrupt { .. }
        | Call::Stop { .. } => 15,
        // The app answers within the browser's start and the command's budget, the margin
        // past them is the link's.
        Call::Browser {
            command,
            timeout_ms,
            ..
        } => return BROWSER_START + command.budget(*timeout_ms) + BROWSER_MARGIN,
    })
}

fn print(out: &str) -> u8 {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => 0,
        // A closed pipe (`| head`): nothing more to say.
        Err(_) => REFUSED,
    }
}

fn refused(message: &str) -> u8 {
    eprintln!("{message}");
    REFUSED
}

fn usage(message: &str) -> u8 {
    eprintln!("sh1ft: {message}\n\n{}", args::USAGE);
    USAGE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(wait: bool) -> Call {
        Call::Run {
            cwd: "/r".into(),
            argv: vec!["pnpm".into(), "dev".into()],
            name: None,
            pane: false,
            rm: false,
            outlive: false,
            wait,
        }
    }

    #[test]
    fn child_timeouts_outlast_the_app() {
        assert_eq!(timeout(&run(false)), Duration::from_secs(20));
        assert_eq!(timeout(&run(true)), Duration::from_secs(190));
        assert_eq!(
            timeout(&Call::Wait { child: "t4".into() }),
            Duration::from_secs(190)
        );
        assert_eq!(timeout(&Call::Ls), Duration::from_secs(15));
        assert_eq!(
            timeout(&Call::Stop { child: "t4".into() }),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn browser_timeouts_outlast_the_app() {
        let browser = |command: BrowserCommand, timeout_ms: Option<u64>| Call::Browser {
            command,
            intent: None,
            timeout_ms,
        };
        let goto = BrowserCommand::Goto { url: "x".into() };
        assert_eq!(
            timeout(&browser(goto.clone(), None)),
            Duration::from_secs(77)
        );
        assert_eq!(timeout(&browser(goto, Some(2000))), Duration::from_secs(69));
        let open = BrowserCommand::Open { url: None };
        assert_eq!(timeout(&browser(open, None)), Duration::from_secs(77));
        assert_eq!(
            timeout(&browser(BrowserCommand::Reload, Some(1000))),
            Duration::from_secs(38)
        );
        assert_eq!(
            timeout(&browser(BrowserCommand::Close, None)),
            Duration::from_secs(47)
        );
    }
}
