use std::env;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use chrono::Local;
use clap::Args;
use serde_json::json;
use sidepulse::client::submit;
use sidepulse::mac::terminal_columns;
use sidepulse::status_view::{ViewOptions, render};
use sidepulse::user_files::UserFiles;
use sidepulse_core::{MonitorSnapshot, python_json};

const TIMEOUT: Duration = Duration::from_millis(500);
const DEFAULT_COLUMNS: usize = 120;
const HIDE_CURSOR: &str = "\x1b[?25l";
const SHOW_CURSOR: &str = "\x1b[?25h";
const CLEAR: &str = "\x1b[2J\x1b[H";

#[derive(Debug, Args)]
pub struct StatusArgs {
    #[arg(long, help = "Print one JSON snapshot per line")]
    json: bool,
    #[arg(long, help = "Include inactive sessions")]
    all: bool,
    #[arg(long, help = "Disable ANSI colors")]
    no_color: bool,
}

#[derive(Debug, Args)]
pub struct LiveArgs {
    #[command(flatten)]
    view: StatusArgs,
    #[arg(long, value_name = "SECONDS", default_value = "1", value_parser = interval)]
    interval: Duration,
    #[arg(long, help = "Show one frame and exit")]
    once: bool,
}

fn interval(text: &str) -> Result<Duration, String> {
    text.parse()
        .ok()
        .filter(|seconds| *seconds > 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .ok_or_else(|| "interval must be a positive finite number".into())
}

fn columns() -> usize {
    let named = env::var("COLUMNS").ok().and_then(|text| text.parse().ok());
    named
        .filter(|columns| *columns > 0)
        .or_else(terminal_columns)
        .unwrap_or(DEFAULT_COLUMNS)
}

fn frame(arguments: &StatusArgs, files: &UserFiles) -> Result<String, String> {
    let request = json!({"v": 1, "type": "get_state"});
    let mut reply =
        submit(&request, &files.sockets(), TIMEOUT).map_err(|error| error.to_string())?;
    let snapshot: MonitorSnapshot = serde_json::from_value(reply["snapshot"].take())
        .map_err(|_| "Invalid daemon response".to_owned())?;
    if arguments.json {
        return Ok(python_json(&snapshot.to_json()));
    }
    let has_color =
        !arguments.no_color && env::var_os("NO_COLOR").is_none() && io::stdout().is_terminal();
    let options = ViewOptions {
        shows_all: arguments.all,
        has_color,
        columns: columns(),
    };
    Ok(render(&snapshot, &options, &Local))
}

fn show(text: &str) -> bool {
    let mut output = io::stdout();
    let result = output.write_all(text.as_bytes());
    result.and_then(|()| output.flush()).is_ok()
}

fn fail(error: &str) -> ExitCode {
    let _ = writeln!(io::stderr(), "sidepulse: {error}");
    ExitCode::FAILURE
}

pub fn run(arguments: &StatusArgs, files: &UserFiles) -> ExitCode {
    match frame(arguments, files) {
        Ok(frame) => {
            show(&format!("{frame}\n"));
            ExitCode::SUCCESS
        }
        Err(error) => fail(&error),
    }
}

fn refresh(arguments: &LiveArgs, files: &UserFiles, end: &Receiver<()>, start: &str) -> ExitCode {
    loop {
        match frame(&arguments.view, files) {
            Ok(frame) if show(&format!("{start}{frame}\n")) => {}
            Ok(_) => return ExitCode::SUCCESS,
            Err(error) => return fail(&error),
        }
        if end.recv_timeout(arguments.interval).is_ok() {
            return ExitCode::SUCCESS;
        }
    }
}

pub fn run_live(arguments: &LiveArgs, files: &UserFiles) -> ExitCode {
    if arguments.once {
        return run(&arguments.view, files);
    }
    let (sender, end) = channel();
    let handled = ctrlc::set_handler(move || {
        let _ = sender.send(());
    });
    if let Err(error) = handled {
        return fail(&error.to_string());
    }
    let is_interactive = !arguments.view.json && io::stdout().is_terminal();
    if is_interactive {
        show(HIDE_CURSOR);
    }
    let start = if is_interactive { CLEAR } else { "" };
    let code = refresh(arguments, files, &end, start);
    if is_interactive {
        show(SHOW_CURSOR);
    }
    code
}
