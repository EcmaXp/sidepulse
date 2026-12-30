pub mod doctor;
pub mod hook_log;
pub mod report;
pub mod status;

use std::io::{self, Write};

pub fn say(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}
