mod cli;

use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use sidepulse::service::{Observation, act, observe, rehearse};
use sidepulse::user_files::UserFiles;

#[derive(Parser)]
#[command(
    name = "sidepulse",
    version,
    about = "Unofficial Rust port of the SidePulse program"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Collect the status of agents in the background")]
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    #[command(about = "Run in the foreground")]
    Run(RunArgs),
}

#[derive(Args)]
struct RunArgs {
    #[arg(
        long,
        conflicts_with_all = ["observe", "socket", "publisher", "session_timeout"],
        help = "Write LEDs and change the sleep settings of this Mac"
    )]
    act: bool,
    #[arg(long, help = "Only collect and answer, without a look at the Mac")]
    observe: bool,
    #[arg(
        long,
        value_name = "PATH",
        required_unless_present = "act",
        help = "The socket to listen on without --act"
    )]
    socket: Option<PathBuf>,
    #[arg(long, value_name = "NAME", default_value = "observer")]
    publisher: String,
    #[arg(long, value_name = "SECONDS", default_value_t = 3600.0)]
    session_timeout: f64,
    #[arg(long, value_name = "DIR", help = "Where Codex keeps its logs")]
    codex_home: Option<PathBuf>,
}

fn default_codex_home() -> PathBuf {
    ["CODEX_SQLITE_HOME", "CODEX_HOME"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|home| !home.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| env::home_dir().unwrap_or_default().join(".codex"))
}

fn start(run: RunArgs) -> io::Result<()> {
    let codex_home = run.codex_home.unwrap_or_else(default_codex_home);
    if run.act {
        return act(&UserFiles::find(|name| env::var_os(name))?, &codex_home);
    }
    let options = Observation {
        socket: run.socket.ok_or(io::ErrorKind::InvalidInput)?,
        publisher: run.publisher,
        session_timeout_seconds: run.session_timeout,
        codex_home,
    };
    if run.observe {
        observe(&options)
    } else {
        rehearse(&options)
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    if arguments.first().is_some_and(|word| word == "hook-log") {
        cli::hook_log::run(&arguments[1..]);
        return ExitCode::SUCCESS;
    }
    let Command::Service {
        action: ServiceAction::Run(run),
    } = Cli::parse().command;
    let result = start(run);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sidepulse service: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_args(line: &str) -> Option<RunArgs> {
        let words = ["sidepulse", "service", "run"].into_iter();
        let cli = Cli::try_parse_from(words.chain(line.split_whitespace())).ok()?;
        let Command::Service {
            action: ServiceAction::Run(run),
        } = cli.command;
        Some(run)
    }

    #[test]
    fn a_service_acts_only_when_the_flag_says_so() {
        assert!(run_args("").is_none());
        assert!(run_args("--observe").is_none());
        assert!(run_args("--socket s").is_some_and(|run| !run.act));
        assert!(run_args("--observe --socket s").is_some_and(|run| !run.act));
        assert!(run_args("--act").is_some_and(|run| run.act && run.socket.is_none()));
    }

    #[test]
    fn a_service_that_acts_takes_no_other_socket_or_name() {
        for other in [
            "--observe",
            "--socket s",
            "--publisher p",
            "--session-timeout 5",
        ] {
            assert!(run_args(&format!("--act {other}")).is_none(), "{other}");
        }
    }
}
