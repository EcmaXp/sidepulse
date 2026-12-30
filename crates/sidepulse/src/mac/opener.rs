use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::programs;
use crate::opening::{Launch, Script};

const INTERVAL: Duration = Duration::from_millis(20);
const FOCUS_LIMIT: Duration = Duration::from_millis(1500);
const START_LIMIT: Duration = Duration::from_secs(10);
const MAX_ANSWER_BYTES: u64 = 64;

fn limit_of(launch: &Launch) -> Duration {
    match launch {
        Launch::Script(Script::ITermStart | Script::GhosttyStart, _) => START_LIMIT,
        Launch::Script(..) => FOCUS_LIMIT,
        _ => START_LIMIT,
    }
}

pub fn launch(launch: &Launch) -> Result<bool, String> {
    let mut program = programs::start_for_user(&launch.command_line())?;
    let deadline = Instant::now() + limit_of(launch);
    let status = loop {
        if let Some(status) = program.status() {
            break status?;
        }
        if Instant::now() >= deadline {
            program.end();
            return Err("the program did not end in time".into());
        }
        thread::sleep(INTERVAL);
    };
    let is_done = match launch {
        Launch::Script(..) => program.output(MAX_ANSWER_BYTES).trim() == "1",
        _ => true,
    };
    Ok(status.success() && is_done)
}

pub fn become_agent(program: &Path, arguments: &[String], folder: &Path) -> String {
    programs::become_program(program, arguments, folder)
}
