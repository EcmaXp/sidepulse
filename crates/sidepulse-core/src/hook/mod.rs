mod event;
mod mode;
mod providers;
mod question;
mod report;
mod status;

pub use event::{canonical_event_name, event_of_line, hook_line, parse_hook_line, route_provider};
pub use mode::mode_of_event;
pub use providers::{normalize_antigravity_payload, normalize_cursor_payload};
pub use report::{Producer, hook_report};
pub use status::{JunieSession, SessionFacts, status_of_event};

use serde_json::Value;

#[cfg(test)]
pub(crate) fn test_status(provider: &str, line: Value) -> (crate::HookEvent, crate::AgentStatus) {
    struct NoFacts;

    impl SessionFacts for NoFacts {
        fn codex_title(&self, _session_id: &str) -> Option<String> {
            None
        }

        fn junie_session(&self, _session_id: &str) -> Option<JunieSession> {
            None
        }

        fn is_plan_review_pending(&self, _event: &crate::HookEvent) -> bool {
            false
        }

        fn is_memory_consolidation(&self, _event: &crate::HookEvent) -> bool {
            false
        }
    }

    let event = parse_hook_line(provider, &line, chrono::Utc::now()).unwrap();
    let status = status_of_event(&event, &NoFacts).unwrap();
    (event, status)
}

pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

pub(crate) fn python_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        value => value.to_string(),
    }
}

pub(crate) fn first_truthy<'a>(raw: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|key| raw.get(*key))
        .find(|value| is_truthy(value))
}
