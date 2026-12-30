use std::io::{self, IsTerminal, Read};
use std::os::fd::AsFd;
use std::path::{self, Path};
use std::process::ExitCode;

use clap::Args;
use nix::poll::{PollFd, PollFlags, poll};
use sidepulse::delivery::{Delivery, DeliveryError, deliver};
use sidepulse::mac::connected_hardware;
use sidepulse::user_files::{UserFiles, expanded};

use super::{complain, say};

const MAX_INPUT_BYTES: u64 = 64 * 1024;
const INPUT_WAIT_MILLIS: u16 = 2000;
const USAGE_ERROR: u8 = 2;

#[derive(Debug, Args)]
pub struct WriteArgs {
    #[arg(help = "The LED program. Escapes like \\n are decoded. Use - to read stdin")]
    text: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        conflicts_with = "all",
        help = "Name of the destination"
    )]
    to: Option<String>,
    #[arg(long, help = "Send to every connected device")]
    all: bool,
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["to", "all"],
        help = "Mounted device folder, LED program file, or USB selector of a Dot"
    )]
    device: Option<String>,
    #[arg(
        long,
        value_name = "NAME",
        help = "File name when the target is a folder"
    )]
    file_name: Option<String>,
    #[arg(long, help = "Show the target without writing")]
    dry_run: bool,
}

fn read_input() -> Result<String, String> {
    let mut text = String::new();
    let read = io::stdin().take(MAX_INPUT_BYTES).read_to_string(&mut text);
    read.map(|_| text).map_err(|error| error.to_string())
}

fn is_input_waiting() -> bool {
    let input = io::stdin();
    if input.is_terminal() {
        return false;
    }
    let mut polled = [PollFd::new(input.as_fd(), PollFlags::POLLIN)];
    poll(&mut polled, INPUT_WAIT_MILLIS).is_ok_and(|count| count > 0)
}

fn program_of(text: Option<&str>) -> Result<String, String> {
    match text {
        Some("-") => read_input(),
        Some(text) => Ok(text.to_owned()),
        None => {
            let piped = if is_input_waiting() {
                read_input()?
            } else {
                String::new()
            };
            Some(piped)
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| "Provide an LED program.".into())
        }
    }
}

pub fn run(arguments: WriteArgs, files: &UserFiles) -> ExitCode {
    let program = match program_of(arguments.text.as_deref()) {
        Ok(program) => program,
        Err(error) => {
            complain("write", &error);
            return ExitCode::from(USAGE_ERROR);
        }
    };
    let device = arguments.device.map(|device| {
        let path = expanded(Path::new(&device), files.home());
        let path = path::absolute(&path).unwrap_or(path);
        path.to_string_lossy().into_owned()
    });
    let delivery = Delivery {
        program,
        device,
        destination: arguments.to,
        sends_to_all: arguments.all,
        file_name: arguments.file_name,
        is_dry_run: arguments.dry_run,
    };
    match deliver(&delivery, &connected_hardware(&files.device_locks())) {
        Ok(lines) => {
            lines.iter().for_each(|line| say(line));
            ExitCode::SUCCESS
        }
        Err(DeliveryError::Wrong(error)) => {
            complain("write", &error);
            ExitCode::from(USAGE_ERROR)
        }
        Err(DeliveryError::Failed { written, errors }) => {
            written.iter().for_each(|line| say(line));
            errors.iter().for_each(|error| complain("write", error));
            ExitCode::FAILURE
        }
    }
}
