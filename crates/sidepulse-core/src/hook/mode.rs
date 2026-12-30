use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::question::{asks_question, without_code_blocks};
use super::status::SessionFacts;
use super::{first_truthy, python_text};
use crate::{AgentMode, HookEvent};

const COMPLETION_PHRASES: [&str; 7] = [
    "turn complete",
    "turn completed",
    "task complete",
    "task completed",
    "completed successfully",
    "work complete",
    "work completed",
];
const INPUT_PHRASES: [&str; 7] = [
    "waiting for your input",
    "waiting for input",
    "needs your input",
    "needs input",
    "permission",
    "approval",
    "confirm",
];

fn mode_of_word(word: &str) -> Option<AgentMode> {
    let mut key = String::new();
    for ch in word.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            key.push(ch);
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    Some(match key.trim_matches('_') {
        "ask" | "question" | "waiting" | "waiting_for_input" | "input" => {
            AgentMode::WaitingForInput
        }
        "blocked" | "error" | "blocked_error" => AgentMode::BlockedError,
        "working" => AgentMode::Working,
        "tool_running" => AgentMode::ToolRunning,
        "progress" | "long_task_progress" => AgentMode::LongTaskProgress,
        "done" | "complete" | "completed" => AgentMode::Completed,
        "idle" | "ready" | "idle_ready" => AgentMode::IdleReady,
        _ => return None,
    })
}

fn mode_of_marker(message: &str) -> Option<AgentMode> {
    static MARKERS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            r"(?im)^\s*<!--\s*(?:sidepulse|agent[-_ ]monitor)\s*:\s*([a-z0-9_ -]+)\s*-->\s*$",
            r"(?im)^\s*<!--\s*(?:sidepulse|agent[-_ ]monitor)\s+(?:status|mode)\s*:\s*([a-z0-9_ -]+)\s*-->\s*$",
            r"(?im)^\s*\[(?:sidepulse|agent[-_ ]monitor)\s+(?:status|mode)\s*:\s*([a-z0-9_ -]+)\]\s*$",
        ]
        .map(|pattern| Regex::new(pattern).unwrap())
    });
    if !message.contains("<!--") && !message.contains('[') {
        return None;
    }
    let text = without_code_blocks(message);
    MARKERS
        .iter()
        .flat_map(|marker| marker.captures_iter(&text))
        .find_map(|found| mode_of_word(&found[1]))
}

pub(crate) fn explicit_mode(event: &HookEvent) -> Option<AgentMode> {
    ["sidepulse_status", "sidepulse_mode"]
        .into_iter()
        .filter_map(|key| event.raw[key].as_str())
        .find_map(mode_of_word)
        .or_else(|| {
            let message = first_truthy(&event.raw, &["last_assistant_message", "message"]);
            mode_of_marker(message?.as_str()?)
        })
}

pub(crate) fn codex_question_tool(event: &HookEvent) -> Option<&str> {
    let name = event.tool_name.as_deref()?.rsplit('.').next()?;
    let is_question = matches!(name, "request_user_input" | "request_user_input_async");
    (event.provider == "codex" && is_question).then_some(name)
}

fn mode_of_notification(raw: &Value) -> AgentMode {
    let field = |key: &str| {
        let text = raw.get(key).map(python_text).unwrap_or_default();
        text.to_lowercase()
    };
    let (kind, message) = (field("notification_type"), field("message"));
    let has = |text: &str, phrases: &[&str]| phrases.iter().any(|phrase| text.contains(phrase));
    let trimmed = format!("{} {}", kind.trim(), message.trim());
    let is_done = has(&trimmed, &COMPLETION_PHRASES)
        || (kind.trim() == "idle_prompt"
            && matches!(message.trim(), "done" | "complete" | "completed"));
    if is_done {
        AgentMode::Completed
    } else if has(&format!("{kind} {message}"), &INPUT_PHRASES) {
        AgentMode::WaitingForInput
    } else {
        AgentMode::Working
    }
}

fn is_failed(response: &Value) -> bool {
    match response {
        Value::Object(fields) => {
            let is_nonzero = |code: &Value| match code {
                Value::Null | Value::Bool(false) => false,
                Value::Number(code) => code.as_f64() != Some(0.0),
                _ => true,
            };
            fields.get("interrupted") == Some(&Value::Bool(true))
                || fields.get("success") == Some(&Value::Bool(false))
                || fields.get("exit_code").is_some_and(is_nonzero)
        }
        Value::String(text) => {
            let text = text.to_lowercase();
            text.contains("exit code: 1") || text.contains("traceback")
        }
        _ => false,
    }
}

fn is_question_accepted(response: &Value) -> bool {
    match response {
        Value::String(text) => {
            serde_json::from_str::<Value>(text).is_ok_and(|reply| reply["accepted"] == true)
        }
        reply => reply["accepted"] == true,
    }
}

fn mode_before_tool(event: &HookEvent) -> AgentMode {
    let is_question = match (event.provider.as_str(), event.tool_name.as_deref()) {
        ("antigravity", Some("ask_question" | "ask_permission"))
        | ("claude" | "junie", Some("AskUserQuestion")) => true,
        _ => codex_question_tool(event).is_some(),
    };
    if is_question {
        AgentMode::WaitingForInput
    } else {
        AgentMode::ToolRunning
    }
}

fn mode_after_tool(event: &HookEvent) -> AgentMode {
    let response = &event.raw["tool_response"];
    if event.provider != "codex" && is_failed(response) {
        return AgentMode::BlockedError;
    }
    let is_queued = codex_question_tool(event) == Some("request_user_input_async");
    if is_queued && is_question_accepted(response) {
        AgentMode::WaitingForInput
    } else {
        AgentMode::Working
    }
}

fn mode_at_stop(event: &HookEvent, facts: &dyn SessionFacts) -> AgentMode {
    let is_codex_turn =
        event.provider == "codex" && event.event_name == "Stop" && event.agent_id.is_none();
    let message = event.raw["last_assistant_message"].as_str();
    let is_waiting = (is_codex_turn && facts.is_plan_review_pending(event))
        || message.is_some_and(asks_question);
    if is_waiting {
        AgentMode::WaitingForInput
    } else {
        AgentMode::Completed
    }
}

pub fn mode_of_event(event: &HookEvent, facts: &dyn SessionFacts) -> Option<AgentMode> {
    let name = event.event_name.as_str();
    if name == "Interrupt" {
        return Some(AgentMode::IdleReady);
    }
    if let Some(mode) = explicit_mode(event) {
        return Some(mode);
    }
    Some(match name {
        "PostToolUseFailure" | "PermissionDenied" if event.provider == "codex" => {
            AgentMode::Working
        }
        "PostToolUseFailure" | "PermissionDenied" | "StopFailure" => AgentMode::BlockedError,
        "PermissionRequest" => AgentMode::WaitingForInput,
        "Notification" => mode_of_notification(&event.raw),
        "PreToolUse" => mode_before_tool(event),
        "PostToolUse" => mode_after_tool(event),
        "PreCompact" | "PostCompact" if event.provider == "claude" => return None,
        "PreCompact" | "PostCompact" | "UserPromptSubmit" | "PreInvocation" | "SubagentStart" => {
            AgentMode::Working
        }
        "Stop" | "SubagentStop" => mode_at_stop(event, facts),
        "SessionEnd" => AgentMode::Completed,
        "SessionStart" => AgentMode::IdleReady,
        _ => return None,
    })
}
