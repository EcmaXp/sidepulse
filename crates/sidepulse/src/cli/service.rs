use std::process::ExitCode;

use clap::Args;
use sidepulse::launch::{Job, Launcher, Outcome};
use sidepulse::mac::launch_control;
use sidepulse::user_files::UserFiles;

use super::{complain, say};

const END_NOTE: &str =
    "Its end allowed sleep (disablesleep 0), so this Mac may sleep with its lid closed.";
const SERVICE_WAIT: &str =
    "Wait: a service that is only half restarted does not keep this Mac awake.";
const MENU_BAR_WAIT: &str = "Wait: the menu bar is only half restarted.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Args)]
pub struct EndArgs {
    #[arg(long, help = "Go on while the lid is closed: this Mac may fall asleep")]
    pub lid_closed: bool,
}

fn carry_out(
    launcher: &mut Launcher,
    order: Order,
    may_be_closed: bool,
) -> Result<Outcome, String> {
    match order {
        Order::Status => launcher.status(),
        Order::Start => launcher.start(),
        Order::Stop => launcher.stop(may_be_closed),
        Order::Restart => launcher.restart(may_be_closed),
    }
}

pub fn run(job: Job, order: Order, may_be_closed: bool, files: &UserFiles) -> ExitCode {
    let (command, name, wait) = match job {
        Job::Service => ("service", "background service", SERVICE_WAIT),
        Job::MenuBar => ("status-bar", "menu bar", MENU_BAR_WAIT),
    };
    let fail = |error: &str| {
        complain(command, error);
        ExitCode::FAILURE
    };
    let user = nix::unistd::getuid().as_raw();
    let control = launch_control(job, files);
    let mut launcher = match Launcher::find(control, job, files.home(), user) {
        Some(launcher) => launcher,
        None if order == Order::Status => {
            say(&format!("{name}: not running"));
            return ExitCode::FAILURE;
        }
        None => {
            return fail(&format!(
                "No launch agent of the SidePulse {name} is installed."
            ));
        }
    };
    if order != Order::Status
        && let Err(error) = ctrlc::set_handler(move || complain(command, wait))
    {
        return fail(&error.to_string());
    }
    let outcome = match carry_out(&mut launcher, order, may_be_closed) {
        Ok(outcome) => outcome,
        Err(error) => return fail(&error),
    };
    say(&format!("{name}: {}", outcome.label()));
    if outcome == Outcome::Started {
        say(&format!("  config: {}", launcher.agent().path.display()));
    }
    if job == Job::Service && matches!(outcome, Outcome::Stopped | Outcome::Restarted) {
        say(&format!("  {END_NOTE}"));
    }
    if outcome == Outcome::Silent || (order == Order::Status && outcome == Outcome::NotRunning) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
