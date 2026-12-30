use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const MAX_BYTES: usize = 65536;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_UPDATED_AT: u64 = 253_402_300_799_999;
pub(crate) const MAX_WAIT_MESSAGE_BYTES: usize = 1024;

const CONTEXT_LIMITS: [(&str, usize); 13] = [
    ("provider", 128),
    ("session_id", 512),
    ("agent_id", 512),
    ("cwd", 4096),
    ("origin", 512),
    ("display_name", 512),
    ("tool_name", 512),
    ("mode", 64),
    ("event_name", 128),
    ("source_name", 256),
    ("title", 512),
    ("title_source", 16),
    ("t3_link", 1024),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusError(String);

impl StatusError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StatusError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for StatusError {}

pub type StatusResult<T> = Result<T, StatusError>;

fn refuse<T>(message: impl Into<String>) -> StatusResult<T> {
    Err(StatusError::new(message))
}

pub type Context = BTreeMap<String, String>;

pub(crate) fn filled<'a>(context: &'a Context, key: &str) -> Option<&'a str> {
    context
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Clear,
}

impl State {
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "idle" => Self::Idle,
            "working" => Self::Working,
            "blocked" => Self::Blocked,
            "done" => Self::Done,
            "error" => Self::Error,
            "clear" => Self::Clear,
            _ => return None,
        })
    }
}

pub(crate) fn is_blocked_kind(kind: &str) -> bool {
    matches!(kind, "permission" | "question" | "auth")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
}

impl Status {
    pub(crate) fn bare(state: State) -> Self {
        Self {
            state,
            id: None,
            msg: None,
            title: None,
            app: None,
            kind: None,
            progress: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Update {
    pub publisher: String,
    pub scope: String,
    pub seq: u64,
    pub updated_at: u64,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
}

impl Update {
    pub(crate) fn context(&self, key: &str) -> Option<&str> {
        self.context.as_ref()?.get(key).map(String::as_str)
    }

    pub(crate) fn filled(&self, key: &str) -> Option<&str> {
        self.context(key).filter(|value| !value.is_empty())
    }
}

pub(crate) fn text(value: &Value, limit: usize, field: &str) -> StatusResult<String> {
    let Some(value) = value.as_str() else {
        return refuse(format!("{field} must be a string"));
    };
    if value.len() > limit || value.chars().any(char::is_control) {
        return refuse(format!(
            "{field} exceeds its limit or contains control characters"
        ));
    }
    Ok(value.to_owned())
}

pub(crate) fn identifier(value: &Value, field: &str) -> StatusResult<String> {
    let result = text(value, 128, field)?;
    if result.is_empty() {
        return refuse(format!("{field} must not be empty"));
    }
    Ok(result)
}

pub(crate) fn integer(value: &Value, field: &str, minimum: u64) -> StatusResult<u64> {
    value
        .as_u64()
        .filter(|value| (minimum..=MAX_SAFE_INTEGER).contains(value))
        .ok_or_else(|| StatusError::new(format!("{field} must be a safe nonnegative integer")))
}

fn is_segment(part: &str) -> bool {
    (1..=32).contains(&part.len())
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte))
}

pub fn validate_status(value: &Value) -> StatusResult<Status> {
    let Some(state) = value["state"].as_str().and_then(State::from_key) else {
        return refuse("Unknown or missing state");
    };
    let mut status = Status::bare(state);
    if let Some(id) = value.get("id") {
        let id = text(id, 128, "id")?;
        let parts: Vec<_> = id.split('/').collect();
        if parts.len() > 8 || !parts.into_iter().all(is_segment) {
            return refuse("Invalid record id");
        }
        status.id = Some(id);
    }
    status.msg = value
        .get("msg")
        .map(|msg| text(msg, 2048, "msg"))
        .transpose()?;
    status.title = value
        .get("title")
        .map(|title| text(title, 192, "title"))
        .transpose()?;
    status.app = value
        .get("app")
        .map(|app| text(app, 32, "app"))
        .transpose()?
        .filter(|app| is_segment(app));
    if state == State::Blocked {
        status.kind = value["kind"]
            .as_str()
            .filter(|kind| is_blocked_kind(kind))
            .map(str::to_owned);
    }
    if matches!(state, State::Working | State::Blocked) {
        status.progress = value["progress"]
            .as_u64()
            .and_then(|progress| u8::try_from(progress).ok())
            .filter(|progress| *progress <= 100);
    }
    Ok(status)
}

fn is_t3_link_part(part: &str) -> bool {
    let mut bytes = part.bytes();
    if part.is_empty() || part == "." || part == ".." {
        return false;
    }
    while let Some(byte) = bytes.next() {
        let is_allowed = if byte == b'%' {
            bytes.next().is_some_and(|digit| digit.is_ascii_hexdigit())
                && bytes.next().is_some_and(|digit| digit.is_ascii_hexdigit())
        } else {
            byte.is_ascii_alphanumeric() || b"_.~+-".contains(&byte)
        };
        if !is_allowed {
            return false;
        }
    }
    true
}

pub fn is_t3_link(link: &str) -> bool {
    link.len() <= 1024
        && link
            .strip_prefix("t3code://threads/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(environment, thread)| {
                is_t3_link_part(environment) && is_t3_link_part(thread)
            })
}

pub fn validate_context(value: &Value) -> StatusResult<Context> {
    if !value.is_object() {
        return refuse("Invalid presentation context");
    }
    let mut context = Context::new();
    for (key, limit) in CONTEXT_LIMITS {
        if let Some(value) = value.get(key) {
            context.insert(key.to_owned(), text(value, limit, key)?);
        }
    }
    if context.get("t3_link").is_some_and(|link| !is_t3_link(link)) {
        return refuse("Invalid T3 Code thread link");
    }
    Ok(context)
}

pub fn check_size(value: &Value) -> StatusResult<()> {
    if value.to_string().len() > MAX_BYTES {
        return refuse("Status message exceeds 65536 bytes");
    }
    Ok(())
}

pub fn validate_update(value: &Value) -> StatusResult<Update> {
    if value["v"].as_u64() != Some(1) {
        return refuse("Unsupported status update");
    }
    check_size(value)?;
    if value["type"] != "program_status" {
        return refuse("Unsupported status update");
    }
    let publisher = identifier(&value["publisher"], "publisher")?;
    let scope = identifier(&value["scope"], "scope")?;
    let seq = integer(&value["seq"], "seq", 1)?;
    let updated_at = integer(&value["updated_at"], "updated_at", 0)?;
    if updated_at > MAX_UPDATED_AT {
        return refuse("updated_at out of range");
    }
    Ok(Update {
        publisher,
        scope,
        seq,
        updated_at,
        status: validate_status(&value["status"])?,
        context: value.get("context").map(validate_context).transpose()?,
    })
}

pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn hook_scope(provider: &str, identity: &str) -> String {
    format!("{provider}-{}", &hex_digest(identity.as_bytes())[..32])
}

pub fn is_herdr_scope(scope: &str) -> bool {
    let is_part = |part: &str| {
        part.len() == 32
            && part
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    scope
        .strip_prefix("herdr-")
        .and_then(|parts| parts.split_once('-'))
        .is_some_and(|(server, pane)| is_part(server) && is_part(pane))
}

pub fn is_integrated_session(scope: &str, context: &Context) -> bool {
    if is_herdr_scope(scope) || filled(context, "t3_link").is_some() {
        return true;
    }
    let (Some(provider), Some(session_id)) =
        (filled(context, "provider"), filled(context, "session_id"))
    else {
        return false;
    };
    scope == hook_scope(provider, session_id)
        || (provider == "opencode" && scope.strip_prefix("opencode-") == Some(session_id))
}
