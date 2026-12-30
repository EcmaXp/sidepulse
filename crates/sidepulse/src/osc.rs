use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::{Map, Value};
use sidepulse_core::{Status, StatusError, StatusResult, validate_status};

pub const MAX_OSC_BYTES: usize = 4096;
const START: &str = "\x1b]7501;";
const ENDS: [&str; 2] = ["\x1b\\", "\x07"];
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

fn refuse<T>(message: impl Into<String>) -> StatusResult<T> {
    Err(StatusError::new(message))
}

fn body_of(line: &str) -> StatusResult<&str> {
    let line = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    if line.len() > MAX_OSC_BYTES {
        return refuse("OSC sequence exceeds 4096 bytes");
    }
    let Some(body) = line.strip_prefix(START) else {
        return refuse("Expected one OSC 7501 sequence beginning with ESC ] 7501 ;");
    };
    let body = ENDS
        .iter()
        .find_map(|end| body.strip_suffix(end))
        .unwrap_or(body);
    if body.contains(['\x1b', '\x07', '\n', '\r']) {
        return refuse("Supply exactly one OSC sequence, without terminal output");
    }
    if body.trim() == "?" || body.trim_start().starts_with("?:") {
        return refuse("OSC capability queries are not status reports");
    }
    Ok(body)
}

fn check_limits(key: &str, value: &str) -> StatusResult<()> {
    if key.len() > 16 {
        return refuse("OSC key exceeds 16 bytes");
    }
    let limit = match key {
        "msg" => 2732,
        "title" => 256,
        "app" => 32,
        "id" => 128,
        _ => return Ok(()),
    };
    if value.len() > limit {
        return refuse(format!("OSC {key} exceeds its encoded limit"));
    }
    let parts: Vec<&str> = value.split('/').collect();
    if key == "id" && (parts.len() > 8 || parts.iter().any(|part| part.len() > 32)) {
        return refuse("OSC id exceeds its segment or depth limit");
    }
    Ok(())
}

fn decoded_text(key: &str, value: &str) -> StatusResult<String> {
    let text = BASE64
        .decode(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let Some(text) = text else {
        return refuse(format!("OSC {key} must be base64 UTF-8"));
    };
    let limit = if key == "msg" { 2048 } else { 192 };
    if text.len() > limit || text.chars().any(char::is_control) {
        return refuse(format!(
            "{key} exceeds its limit or contains control characters"
        ));
    }
    Ok(text)
}

fn progress_of(value: &str) -> Value {
    let digits = value.trim_start_matches('0');
    let is_number = !value.is_empty()
        && digits.len() <= 3
        && digits.bytes().all(|digit| digit.is_ascii_digit());
    if is_number {
        digits.parse::<u16>().unwrap_or(0).into()
    } else {
        Value::Null
    }
}

pub fn parse_osc(line: &str) -> StatusResult<Status> {
    let mut fields = Map::new();
    for pair in body_of(line)?.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let blanks = [' ', '\t', '\r', '\n'];
        let (key, value) = (key.trim_matches(blanks), value.trim_matches(blanks));
        check_limits(key, value)?;
        let is_key = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_lowercase());
        let is_value = value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.,+/=-".contains(&byte));
        if !is_key || !is_value {
            continue;
        }
        let value = match key {
            "msg" | "title" => decoded_text(key, value)?.into(),
            "progress" => progress_of(value),
            "state" | "id" | "app" | "kind" => value.into(),
            _ => continue,
        };
        fields.insert(key.to_owned(), value);
    }
    validate_status(&Value::Object(fields))
}
