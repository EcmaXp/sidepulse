pub mod doctor;
pub mod hook_log;
pub mod report;
pub mod service;
pub mod status;
pub mod write;

use std::io::{self, Write};

pub fn say(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

pub fn complain(command: &str, text: &str) {
    let _ = writeln!(io::stderr(), "sidepulse {command}: {text}");
}
