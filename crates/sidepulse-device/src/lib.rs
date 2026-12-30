//! Portable SidePulse LED program generation.

use std::io;
use std::path::Path;

use sidepulse_core::{AgentMode, python_lines};

pub mod animations;
pub mod battery;
pub mod battery_diagnostics;
pub mod led_runtime;
pub mod read2me;
pub mod status_file;
pub mod temperature;
pub mod transport;
pub mod usb;
pub mod virtual_led;

pub const DEFAULT_FILE_NAME: &str = "LEDS.LED";
pub const MAX_LED_BYTES: usize = 512;
pub const MAX_LED_LINES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedDisplayState {
    Idle,
    Working,
    Done,
    Ask,
}

pub fn display_state_for_mode(mode: AgentMode) -> LedDisplayState {
    match mode {
        AgentMode::WaitingForInput | AgentMode::BlockedError => LedDisplayState::Ask,
        AgentMode::Working | AgentMode::ToolRunning | AgentMode::LongTaskProgress => {
            LedDisplayState::Working
        }
        AgentMode::Completed => LedDisplayState::Done,
        _ => LedDisplayState::Idle,
    }
}

pub fn led_count_for_target(target: &Path) -> usize {
    let name = target
        .parent()
        .and_then(Path::file_name)
        .map(|name| normalized_name(&name.to_string_lossy()))
        .unwrap_or_default();
    if name.contains("sidepulsedot") || name.contains("pulsedot") {
        2
    } else {
        8
    }
}

pub fn program_for_mode(mode: AgentMode, led_count: usize, brightness: u8) -> String {
    let raw = match (display_state_for_mode(mode), led_count == 2) {
        (LedDisplayState::Idle, true) => include_str!("../resources/animations/idle-pulse-2.LED"),
        (LedDisplayState::Idle, false) => include_str!("../resources/animations/idle-pulse-8.LED"),
        (LedDisplayState::Working, true) => include_str!("../resources/animations/cyan-roll-2.LED"),
        (LedDisplayState::Working, false) => {
            include_str!("../resources/animations/cyan-roll-8.LED")
        }
        (LedDisplayState::Ask, _) => include_str!("../resources/animations/amber-pulse.LED"),
        (LedDisplayState::Done, _) => include_str!("../resources/animations/solid-green.LED"),
    };
    apply_brightness(raw.trim(), brightness)
}

pub fn normalize_led_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let replacement = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('t') => Some('\t'),
                Some('\\') => Some('\\'),
                _ => None,
            };
            if let Some(replacement) = replacement {
                chars.next();
                out.push(replacement);
                continue;
            }
        }
        out.push(ch);
    }
    out
}

pub fn validate_led_text(text: &str) -> io::Result<()> {
    if text.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "LED program is empty",
        ));
    }
    if text.len() > MAX_LED_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "LED program exceeds 512 bytes",
        ));
    }
    if python_lines(text).len() > MAX_LED_LINES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "LED program exceeds 20 lines",
        ));
    }
    Ok(())
}

pub fn is_device_name(name: &str) -> bool {
    let name = normalized_name(name);
    ["sidepulsepro", "sidepulsedot", "pulsedot"]
        .iter()
        .any(|hint| name.contains(hint))
}

fn normalized_name(name: &str) -> String {
    name.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn authored_brightness(line: &str) -> Option<u8> {
    let mut parts = line.split_whitespace();
    let key = parts.next()?;
    let digits = parts.next()?;
    let is_setting = key.eq_ignore_ascii_case("brightness")
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && parts.next().is_none();
    is_setting.then(|| digits.parse().unwrap_or(u8::MAX))
}

pub fn apply_brightness(program: &str, brightness: u8) -> String {
    let mut found = false;
    let lines: Vec<_> = python_lines(program)
        .into_iter()
        .map(|line| {
            if let Some(value) = authored_brightness(line) {
                found = true;
                let scaled =
                    ((u16::from(value) * u16::from(brightness)) as f64 / 255.0).round() as u8;
                return format!("brightness {scaled}");
            }
            line.to_owned()
        })
        .collect();
    let normalized = lines.join("\n");
    if found || brightness == 255 {
        normalized
    } else {
        format!("brightness {brightness}\n{normalized}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_programs_match_existing_two_led_device() {
        assert_eq!(
            program_for_mode(AgentMode::Working, 2, 255),
            "off 320ms cosine\n0:#00E5FF 760ms pulse 0ms; 1:#00E5FF 760ms pulse 260ms\nrepeat"
        );
        assert_eq!(
            program_for_mode(AgentMode::IdleReady, 2, 255),
            "off 2s\n0:#006060 1:#006060 2s ease\nrepeat"
        );
        assert_eq!(
            program_for_mode(AgentMode::Completed, 2, 64),
            "brightness 64\n#00FF66 320ms cosine"
        );
    }

    #[test]
    fn normalizes_and_rejects_out_of_bounds_programs() {
        assert_eq!(
            normalize_led_text(r"off\n#FF00FF pulse"),
            "off\n#FF00FF pulse"
        );
        assert!(validate_led_text(&"x".repeat(513)).is_err());
        assert!(validate_led_text(&["off"; 20].join("\n")).is_ok());
        assert!(validate_led_text(&["off"; 21].join("\n")).is_err());
    }
}
