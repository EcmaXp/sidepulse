use std::io::{self, Write};

pub fn say(line: &str) {
    let _ = writeln!(io::stderr(), "sidepulse service: {line}");
}
