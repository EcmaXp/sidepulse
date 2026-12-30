use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use sidepulse::service::{Observation, observe};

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
        required = true,
        help = "Only collect and answer: write no LED and never change the sleep settings"
    )]
    observe: bool,
    #[arg(long, value_name = "PATH", help = "The socket to listen on")]
    socket: PathBuf,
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

fn main() -> ExitCode {
    let Command::Service {
        action: ServiceAction::Run(run),
    } = Cli::parse().command;
    debug_assert!(run.observe);
    let result = observe(&Observation {
        socket: run.socket,
        publisher: run.publisher,
        session_timeout_seconds: run.session_timeout,
        codex_home: run.codex_home.unwrap_or_else(default_codex_home),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sidepulse service: {error}");
            ExitCode::FAILURE
        }
    }
}
