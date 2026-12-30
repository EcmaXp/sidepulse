mod cli;

use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand};
use cli::service::{EndArgs, Order};
use sidepulse::events::{UiCommand, request_ui};
use sidepulse::launch::Job;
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
    #[command(about = "Show the status of all sessions once")]
    Status(cli::status::StatusArgs),
    #[command(about = "Show the status of all sessions again and again")]
    Live(cli::status::LiveArgs),
    #[command(about = "Show which agents have hooks for SidePulse")]
    Doctor(cli::doctor::DoctorArgs),
    #[command(about = "Report the status of a program")]
    Report(cli::report::ReportArgs),
    #[command(about = "Send an LED program to a device")]
    Write(cli::write::WriteArgs),
    #[command(about = "Collect the status of agents in the background")]
    Service {
        #[command(subcommand)]
        action: Option<ServiceAction>,
    },
    #[command(about = "Show or change whether launchd runs the menu bar")]
    StatusBar {
        #[command(subcommand)]
        action: Option<MenuBarAction>,
    },
    #[command(about = "Ask the running menu bar to open the settings")]
    Settings,
    #[command(about = "Ask the running menu bar to open its menu")]
    Menu,
    #[command(about = "Print the version")]
    Version,
}

#[derive(Subcommand)]
enum ServiceAction {
    #[command(about = "Run in the foreground")]
    Run(RunArgs),
    #[command(about = "Say whether launchd runs the service")]
    Status,
    #[command(about = "Let launchd start the service")]
    Start,
    #[command(about = "Let launchd end the service: this Mac may sleep then")]
    Stop(EndArgs),
    #[command(about = "End the service and start it again: this Mac may sleep in between")]
    Restart(EndArgs),
}

#[derive(Clone, Copy, Subcommand)]
enum MenuBarAction {
    #[command(about = "Say whether launchd runs the menu bar")]
    Status,
    #[command(about = "Let launchd start the menu bar")]
    Start,
    #[command(about = "Let launchd end the menu bar, not the service")]
    Stop,
    #[command(about = "End the menu bar and start it again")]
    Restart,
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
        return act(&UserFiles::of_this_user()?, &codex_home);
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

fn run_service(run: RunArgs) -> ExitCode {
    match start(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sidepulse service: {error}");
            ExitCode::FAILURE
        }
    }
}

fn ask_menu_bar(command: UiCommand, name: &str, files: &UserFiles) -> ExitCode {
    if request_ui(&files.event_sockets(), command) {
        return ExitCode::SUCCESS;
    }
    cli::complain(
        name,
        "The menu bar does not answer. Start it with sidepulse status-bar start.",
    );
    ExitCode::FAILURE
}

fn carry_out(command: Command, files: &UserFiles) -> ExitCode {
    let action = match command {
        Command::Settings => return ask_menu_bar(UiCommand::OpenSettings, "settings", files),
        Command::Menu => return ask_menu_bar(UiCommand::OpenMenu, "menu", files),
        Command::StatusBar { action } => {
            let order = match action.unwrap_or(MenuBarAction::Status) {
                MenuBarAction::Status => Order::Status,
                MenuBarAction::Start => Order::Start,
                MenuBarAction::Stop => Order::Stop,
                MenuBarAction::Restart => Order::Restart,
            };
            return cli::service::run(Job::MenuBar, order, false, files);
        }
        Command::Status(arguments) => return cli::status::run(&arguments, files),
        Command::Live(arguments) => return cli::status::run_live(&arguments, files),
        Command::Doctor(arguments) => return cli::doctor::run(&arguments, files),
        Command::Report(arguments) => return cli::report::run(&arguments, files),
        Command::Write(arguments) => return cli::write::run(arguments, files),
        Command::Version => {
            cli::say(concat!("sidepulse ", env!("CARGO_PKG_VERSION")));
            return ExitCode::SUCCESS;
        }
        Command::Service { action } => action.unwrap_or(ServiceAction::Status),
    };
    let (order, may_be_closed) = match action {
        ServiceAction::Run(run) => return run_service(run),
        ServiceAction::Status => (Order::Status, false),
        ServiceAction::Start => (Order::Start, false),
        ServiceAction::Stop(end) => (Order::Stop, end.lid_closed),
        ServiceAction::Restart(end) => (Order::Restart, end.lid_closed),
    };
    cli::service::run(Job::Service, order, may_be_closed, files)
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
    if arguments.is_empty() {
        let _ = Cli::command().print_help();
        return ExitCode::SUCCESS;
    }
    match UserFiles::of_this_user() {
        Ok(files) => carry_out(Cli::parse().command, &files),
        Err(error) => {
            eprintln!("sidepulse: {error}");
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
        match cli.command {
            Command::Service {
                action: Some(ServiceAction::Run(run)),
            } => Some(run),
            _ => None,
        }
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
