use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Map, Value, json};

use super::{first_truthy, is_truthy, python_text};
use crate::{HookEvent, is_t3_link, origin_label_from_payload};

const KNOWN_EVENTS: [&str; 17] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "PermissionDenied",
    "Notification",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "StopFailure",
    "SessionEnd",
    "Interrupt",
    "PreInvocation",
];
const NAME_KEYS: [&str; 4] = [
    "hook_event_name",
    "hookEventName",
    "event_name",
    "eventName",
];
const ALIASES: [(&str, &str); 14] = [
    ("sessionId", "session_id"),
    ("projectPath", "project_path"),
    ("turnId", "turn_id"),
    ("agentId", "agent_id"),
    ("workspaceRoot", "cwd"),
    ("toolName", "tool_name"),
    ("toolInput", "tool_input"),
    ("toolUseId", "tool_use_id"),
    ("toolResponse", "tool_response"),
    ("lastAssistantMessage", "last_assistant_message"),
    ("notificationType", "notification_type"),
    ("agentOrigin", "agent_origin"),
    ("agentOriginKind", "agent_origin_kind"),
    ("sidepulseOrigin", "sidepulse_origin"),
];

fn alias_key(name: &str) -> String {
    let mut key = String::new();
    let mut follows_lower = false;
    for ch in name.trim().chars() {
        if !ch.is_ascii_alphanumeric() {
            if !key.ends_with('_') {
                key.push('_');
            }
            follows_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && follows_lower {
            key.push('_');
        }
        key.push(ch.to_ascii_lowercase());
        follows_lower = !ch.is_ascii_uppercase();
    }
    key.trim_matches('_').to_owned()
}

pub fn canonical_event_name(name: &str) -> Option<&'static str> {
    let key = alias_key(name);
    if key == "subagent_end" {
        return Some("SubagentStop");
    }
    KNOWN_EVENTS
        .into_iter()
        .find(|event| alias_key(event) == key)
}

fn is_from_grok(raw: &Value) -> bool {
    let path = first_truthy(raw, &["transcriptPath", "transcript_path"])
        .map(python_text)
        .unwrap_or_default();
    path.contains("/.grok/") || path.contains("\\.grok\\") || raw.get("hookEventName").is_some()
}

pub fn event_of_line<'a>(provider: &str, line: &'a Value) -> &'a Value {
    match line.get("event") {
        Some(event) if provider == "codex" && event.is_object() => event,
        _ => line,
    }
}

pub fn route_provider<'a>(provider: &'a str, line: &Value) -> &'a str {
    if provider == "claude" && is_from_grok(line) {
        "grok"
    } else {
        provider
    }
}

pub fn hook_line(provider: &str, payload_text: &str, now: DateTime<Utc>) -> Value {
    let text = if payload_text.is_empty() {
        "{}"
    } else {
        payload_text
    };
    let payload = parsed(text).unwrap_or_else(|error| {
        json!({
            "hook_event_name": "ParseError",
            "raw": payload_text,
            "parse_error": error.to_string(),
        })
    });
    let logged_at = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    match payload {
        Value::Object(mut line) if provider != "codex" => {
            if !line.get("logged_at").is_some_and(is_truthy) {
                line.insert("logged_at".into(), logged_at.into());
            }
            Value::Object(line)
        }
        payload => json!({"logged_at": logged_at, "event": payload}),
    }
}

fn parsed(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(text)
        .or_else(|error| serde_json::from_str(&without_lone_surrogates(text)).map_err(|_| error))
}

fn escaped_unit(text: &str) -> Option<u16> {
    let digits = text.strip_prefix('\\')?.strip_prefix('u')?.get(..4)?;
    u16::from_str_radix(digits, 16).ok()
}

fn without_lone_surrogates(text: &str) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('\\') {
        clean.push_str(&rest[..start]);
        rest = &rest[start..];
        let unit = escaped_unit(rest);
        let next = unit.and_then(|_| escaped_unit(&rest[6..]));
        let (replacement, length) = match (unit, next) {
            (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff)) => (None, 12),
            (Some(0xd800..=0xdfff), _) => (Some("?"), 6),
            (Some(_), _) => (None, 6),
            (None, _) => (None, 1 + rest[1..].chars().next().map_or(0, char::len_utf8)),
        };
        clean.push_str(replacement.unwrap_or(&rest[..length]));
        rest = &rest[length..];
    }
    clean.push_str(rest);
    clean
}

fn parsed_time(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(value) {
        return Some(time.with_timezone(&Utc));
    }
    [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ]
    .into_iter()
    .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
    .or_else(|| {
        let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
        date.and_hms_opt(0, 0, 0)
    })
    .map(|time| time.and_utc())
}

fn first_text(raw: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| raw.get(*key))
        .filter(|value| !value.is_null())
        .map(python_text)
        .find(|text| !text.is_empty())
}

fn normalized(raw: &Map<String, Value>, name: &str, logged_at: Option<&Value>) -> Value {
    let mut raw = raw.clone();
    raw.entry("hook_event_name").or_insert_with(|| name.into());
    if let Some(logged_at) = logged_at {
        raw.entry("logged_at").or_insert_with(|| logged_at.clone());
    }
    for (source, target) in ALIASES {
        if !raw.contains_key(target)
            && let Some(value) = raw.get(source).cloned()
        {
            raw.insert(target.into(), value);
        }
    }
    Value::Object(raw)
}

pub fn parse_hook_line(provider: &str, line: &Value, now: DateTime<Utc>) -> Option<HookEvent> {
    let raw = event_of_line(provider, line);
    let is_wrapped = !std::ptr::eq(raw, line);
    let logged_at = if is_wrapped {
        first_truthy(line, &["logged_at"]).or_else(|| raw.get("logged_at"))
    } else {
        first_truthy(raw, &["logged_at"]).or_else(|| raw.get("timestamp"))
    };
    let provider = route_provider(provider, raw);
    let event_name = canonical_event_name(first_truthy(raw, &NAME_KEYS)?.as_str()?)?;
    let logged_at = logged_at.filter(|value| !value.is_null());
    let raw = normalized(raw.as_object()?, event_name, logged_at);
    let cwd_keys: &[&str] = if provider == "junie" {
        &["project_path", "projectPath", "cwd"]
    } else {
        &["cwd", "workspaceRoot"]
    };
    Some(HookEvent {
        provider: provider.to_owned(),
        logged_at: logged_at
            .and_then(Value::as_str)
            .and_then(parsed_time)
            .unwrap_or(now),
        event_name: event_name.to_owned(),
        session_id: first_text(&raw, &["session_id", "sessionId"]),
        turn_id: first_text(&raw, &["turn_id", "turnId"]),
        agent_id: first_text(&raw, &["agent_id", "agentId"]),
        cwd: first_text(&raw, cwd_keys),
        tool_name: first_text(&raw, &["tool_name", "toolName"]),
        message: first_text(
            &raw,
            &[
                "message",
                "last_assistant_message",
                "lastAssistantMessage",
                "error_details",
            ],
        ),
        origin: origin_label_from_payload(provider, &raw),
        t3_link: raw["t3_link"]
            .as_str()
            .filter(|link| is_t3_link(link))
            .map(str::to_owned),
        raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_names_are_known_in_every_spelling() {
        for name in [
            "PostToolUseFailure",
            "post_tool_use_failure",
            " post-tool-use-failure ",
        ] {
            assert_eq!(canonical_event_name(name), Some("PostToolUseFailure"));
        }
        assert_eq!(canonical_event_name("subagent_end"), Some("SubagentStop"));
        assert_eq!(canonical_event_name("beforeSubmitPrompt"), None);
        assert_eq!(canonical_event_name(""), None);
    }

    fn escaped(unit: u16) -> String {
        format!("\\u{unit:04x}")
    }

    #[test]
    fn a_text_that_was_cut_within_an_emoji_is_still_an_event() {
        let now = DateTime::UNIX_EPOCH;
        let (high, low) = (escaped(0xd83d), escaped(0xde00));
        let cut = format!(
            r#"{{"hook_event_name":"Stop","message":"a{high}","b":"{high}{low}\{high}","c":"{low}b"}}"#
        );
        let line = hook_line("claude", &cut, now);
        assert_eq!(line["hook_event_name"], "Stop");
        assert_eq!(line["message"], "a?");
        assert_eq!(line["b"], format!("\u{1f600}{high}"));
        assert_eq!(line["c"], "?b");
        let half = &high[..4];
        for broken in [
            "\\",
            "{\"a\":\"\\",
            "\\한",
            half,
            &format!("{high}{half}"),
            "",
        ] {
            hook_line("claude", broken, now);
        }
    }
}
