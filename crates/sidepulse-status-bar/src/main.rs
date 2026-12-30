use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::SystemTime;

use sidepulse::files::SettingsFile;
use sidepulse::mac::become_agent;
use sidepulse::opening::start_for;
use sidepulse::user_files::UserFiles;
use sidepulse_status_bar::app;
use sidepulse_status_bar::perform::Context;
use sidepulse_status_bar::watch::Watcher;

const USAGE: &str = "Unofficial Rust port of the SidePulse menu bar

usage: sidepulse-status-bar run           show the menu bar item
       sidepulse-status-bar watch         print the state without a menu bar item
       sidepulse-status-bar resume <id>   open the session of a request
       sidepulse-status-bar --version";

fn resume(id: &str, files: &UserFiles) -> Result<(), String> {
    let path = env::var_os("PATH").unwrap_or_default();
    let start = start_for(&files.resume_requests(), id, &path, SystemTime::now())?;
    let mut output = io::stdout();
    let _ = write!(output, "\x1b]0;{}\x07", start.title);
    let _ = output.flush();
    Err(become_agent(
        &start.program,
        &start.arguments,
        &start.folder,
    ))
}

fn carry_out(words: &[&str]) -> Result<(), String> {
    let files = UserFiles::of_this_user().map_err(|error| error.to_string())?;
    if let ["resume", id] = words {
        return resume(id, &files);
    }
    let settings = Arc::new(SettingsFile::new(files.settings()));
    let (wake, waits) = mpsc::channel();
    if words == ["run"] {
        return app::run(
            Context {
                files,
                settings,
                wake,
            },
            waits,
        );
    }
    Watcher::new(files, settings).run(None, &waits, |_| {});
    Ok(())
}

fn main() -> ExitCode {
    let words: Vec<String> = env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let result = match words[..] {
        ["run" | "watch"] | ["resume", _] => carry_out(&words),
        ["--version" | "-V"] => {
            println!(concat!("sidepulse-status-bar ", env!("CARGO_PKG_VERSION")));
            Ok(())
        }
        ["--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sidepulse-status-bar: {error}");
            ExitCode::FAILURE
        }
    }
}
