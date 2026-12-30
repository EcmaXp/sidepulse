use serde_json::{Map, Value, json};

use super::{first_truthy, is_truthy, python_text};

const ANTIGRAVITY_EVENTS: [&str; 5] = [
    "SessionStart",
    "PreInvocation",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];

fn cursor_event(name: &str) -> &str {
    match name {
        "sessionStart" => "SessionStart",
        "sessionEnd" => "SessionEnd",
        "beforeSubmitPrompt" => "UserPromptSubmit",
        "preToolUse" | "beforeShellExecution" => "PreToolUse",
        "afterShellExecution" | "afterFileEdit" | "postToolUse" => "PostToolUse",
        "postToolUseFailure" => "PostToolUseFailure",
        "stop" => "Stop",
        name => name,
    }
}

fn field(payload: &Value, key: &str) -> Value {
    payload.get(key).cloned().unwrap_or_default()
}

fn cursor_folder(payload: &Value) -> Option<String> {
    let roots = first_truthy(payload, &["workspace_roots", "workspaceRoots"]);
    roots
        .and_then(Value::as_array)
        .and_then(|roots| roots.first())
        .or_else(|| first_truthy(payload, &["workspace_root"]))
        .map(python_text)
}

pub fn normalize_cursor_payload(event: &str, payload: &Value) -> Value {
    let mut result = payload.as_object().cloned().unwrap_or_default();
    let mut set = |key: &str, value: Value| result.insert(key.to_owned(), value);
    set("hook_event_name", cursor_event(event).into());
    let session = first_truthy(payload, &["conversation_id", "conversationId"]);
    set(
        "session_id",
        session.map(python_text).unwrap_or_default().into(),
    );
    set("agent_origin", "Cursor".into());
    set("agent_origin_kind", "cursor_app".into());
    set("agent_origin_source", "hook:cursor".into());
    set("agent_origin_confidence", "explicit".into());
    if let Some(folder) = cursor_folder(payload) {
        set("cwd", folder.into());
    }
    let tool_name = |default: &str| {
        let name = first_truthy(payload, &["tool_name"]).map(python_text);
        Value::from(name.unwrap_or_else(|| default.to_owned()))
    };
    match event {
        "beforeShellExecution" | "preToolUse" => {
            set("tool_name", tool_name("shell"));
            let input = first_truthy(payload, &["tool_input"]).cloned();
            let command = || json!({"command": field(payload, "command")});
            set("tool_input", input.unwrap_or_else(command));
        }
        "afterShellExecution" | "afterFileEdit" | "postToolUse" | "postToolUseFailure" => {
            set("tool_name", tool_name(event));
            set(
                "tool_response",
                json!({
                    "status": field(payload, "status"),
                    "exit_code": field(payload, "exit_code"),
                    "error": field(payload, "error_message"),
                }),
            );
        }
        _ => {}
    }
    let error = first_truthy(payload, &["error_message"]).filter(|_| event == "postToolUseFailure");
    if let Some(error) = error {
        set("message", python_text(error).into());
    }
    if event == "stop"
        && let Some(status) = payload["status"].as_str()
    {
        set("message", format!("Cursor stopped: {status}").into());
    }
    Value::Object(result)
}

fn antigravity_origin(transcript: &str) -> &'static str {
    let transcript = transcript.replace('\\', "/");
    let folder = transcript
        .rsplit_once("/brain/")
        .map_or("", |(folder, _)| folder);
    match folder.rsplit('/').next() {
        Some("antigravity") => "Antigravity App",
        Some("antigravity-cli") => "Antigravity CLI",
        Some("antigravity-ide") => "Antigravity IDE",
        _ => "Antigravity",
    }
}

fn add_antigravity_tool(result: &mut Map<String, Value>, event: &str, raw: &Value) {
    if let Some(tool) = raw["toolCall"].as_object() {
        let name = tool.get("name").cloned().unwrap_or_default();
        if name == "ask_question" {
            let input = tool.get("args").cloned().unwrap_or_default();
            result.insert("tool_input".into(), input);
        }
        result.insert("tool_name".into(), name);
    }
    if event == "PostToolUse"
        && let Some(error) = first_truthy(raw, &["error"])
    {
        result.insert("hook_event_name".into(), "PostToolUseFailure".into());
        result.insert("error_details".into(), error.clone());
    }
}

pub fn normalize_antigravity_payload(event: Option<&str>, raw: &Value) -> Option<Value> {
    let event = event.filter(|event| ANTIGRAVITY_EVENTS.contains(event))?;
    let session = raw["conversationId"]
        .as_str()
        .filter(|session| !session.trim().is_empty())?;
    let transcript = raw
        .get("transcriptPath")
        .map(python_text)
        .unwrap_or_default();
    let mut result = Map::new();
    result.insert("hook_event_name".into(), event.into());
    result.insert("session_id".into(), session.into());
    result.insert(
        "agent_origin".into(),
        antigravity_origin(&transcript).into(),
    );
    if let Some(folder) = raw["workspacePaths"][0].as_str() {
        result.insert("cwd".into(), folder.into());
    }
    match event {
        "PreInvocation" => {
            result.insert("prompt".into(), field(raw, "lastUserInput"));
        }
        "PreToolUse" | "PostToolUse" => add_antigravity_tool(&mut result, event, raw),
        "Stop" => {
            let reason = &raw["terminationReason"];
            let has_failed = is_truthy(&raw["error"])
                || matches!(reason.as_str(), Some("error" | "max_steps_exceeded"));
            if has_failed {
                let detail = first_truthy(raw, &["error"]).unwrap_or(reason);
                result.insert("hook_event_name".into(), "StopFailure".into());
                result.insert("error_details".into(), detail.clone());
            } else if raw["fullyIdle"] == false {
                result.insert("sidepulse_status".into(), "working".into());
            }
        }
        _ => {}
    }
    Some(Value::Object(result))
}
