use serde_json::{Map, Value, json};

use super::mode::{codex_question_tool, explicit_mode};
use super::status::{Metadata, SessionFacts, is_internal, status_with};
use crate::program_update::hex_digest;
use crate::{AgentMode, HookEvent, StatusResult, hook_scope, python_json, validate_status};

const MAX_MESSAGE_BYTES: usize = 1024;
const BROWSER_WAIT_SECONDS: u64 = 10;
const TURN_EVENTS: [&str; 6] = [
    "UserPromptSubmit",
    "Stop",
    "SubagentStop",
    "Interrupt",
    "SessionEnd",
    "SessionStart",
];
const CONTEXT_LIMITS: [(&str, usize); 5] = [
    ("origin", 512),
    ("display_name", 512),
    ("tool_name", 512),
    ("source_name", 256),
    ("title", 512),
];

pub struct Producer {
    pub host: String,
    pub request_id: String,
    pub pane_scope: Option<String>,
}

fn clean_text(text: &str, limit: usize) -> String {
    let mut clean: String = text
        .chars()
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect();
    clean.truncate(clean.floor_char_boundary(limit));
    clean
}

fn question_of(input: &Value) -> Option<String> {
    let questions = input["questions"].as_array()?;
    let text = questions
        .iter()
        .flat_map(|question| ["question", "title", "header"].map(|key| question.get(key)))
        .flatten()
        .filter_map(Value::as_str)
        .find(|text| !text.trim().is_empty())?;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(clean_text(&text, MAX_MESSAGE_BYTES))
}

fn short_digest(text: &str) -> String {
    hex_digest(text.as_bytes())[..32].to_owned()
}

fn wait_id(event: &HookEvent) -> String {
    let agent = event.agent_id.as_deref();
    let prefix = agent.map_or_else(String::new, |id| format!("agents/{}/", short_digest(id)));
    let invocation = event.raw["tool_use_id"]
        .as_str()
        .filter(|id| !id.is_empty());
    let identity = match invocation {
        Some(id) => json!(["tool_use_id", id]),
        None => json!([event.tool_name, event.raw["tool_input"]]),
    };
    format!(
        "{prefix}permissions/{}",
        short_digest(&python_json(&identity))
    )
}

fn state_of(mode: AgentMode) -> Option<&'static str> {
    Some(match mode {
        AgentMode::IdleReady => "idle",
        AgentMode::Working | AgentMode::ToolRunning | AgentMode::LongTaskProgress => "working",
        AgentMode::WaitingForInput => "blocked",
        AgentMode::BlockedError => "error",
        AgentMode::Completed => "done",
        AgentMode::Unknown => return None,
    })
}

fn is_web_page(url: &str) -> bool {
    let Some((scheme, rest)) = url.trim().split_once("://") else {
        return false;
    };
    let is_web = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
    let place = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let place = place.rsplit('@').next().unwrap_or_default();
    let host = match place.strip_prefix('[') {
        Some(address) => address.split_once(']').map_or("", |(host, _)| host),
        None => place.split(':').next().unwrap_or_default(),
    };
    is_web && !host.is_empty()
}

fn add_browser_wait(report: &mut Value, event: &HookEvent, mode: AgentMode) {
    let Some(invocation) = event.raw["tool_use_id"]
        .as_str()
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let call = hex_digest(invocation.as_bytes());
    if event.event_name == "PostToolUse" {
        if mode == AgentMode::Working && explicit_mode(event).is_none() {
            report["_finished_tool"] = call.into();
        }
        return;
    }
    let opens_page = matches!(
        event.tool_name.as_deref(),
        Some("mcp__Claude_Browser__navigate" | "mcp__Claude_Browser__preview_start")
    );
    let is_waiting = event.event_name == "PreToolUse"
        && opens_page
        && mode == AgentMode::ToolRunning
        && event.raw["tool_input"]["url"]
            .as_str()
            .is_some_and(is_web_page);
    if is_waiting {
        report["_tool_wait"] = json!({
            "call": call,
            "seconds": BROWSER_WAIT_SECONDS,
            "message": "Check the browser pane \u{2014} this page is still opening.",
        });
    }
}

fn status_fields(provider: &str, event: &HookEvent, mode: AgentMode) -> Option<Map<String, Value>> {
    let mut status = Map::new();
    let state = state_of(mode)?;
    status.insert("state".into(), state.into());
    if let Some(id) = &event.agent_id {
        status.insert("id".into(), format!("agents/{}", short_digest(id)).into());
    }
    let is_claude_question = is_claude_question(provider, event);
    if event.event_name == "PermissionRequest" && !is_claude_question {
        status.insert("id".into(), wait_id(event).into());
    }
    if state == "blocked" {
        let asks_permission = event.event_name.to_lowercase().contains("permission")
            || (provider == "antigravity" && event.tool_name.as_deref() == Some("ask_permission"));
        let kind = if asks_permission && !is_claude_question {
            "permission"
        } else {
            "question"
        };
        status.insert("kind".into(), kind.into());
    }
    let question = (mode == AgentMode::WaitingForInput)
        .then(|| question_of(&event.raw["tool_input"]))
        .flatten();
    if let Some(message) = question.or_else(|| event.message.clone()) {
        let message = clean_text(&message, MAX_MESSAGE_BYTES);
        status.insert("msg".into(), message.into());
    }
    let app = if provider == "claude" {
        "claude-code"
    } else {
        provider
    };
    status.insert("app".into(), app.into());
    Some(status)
}

fn is_claude_question(provider: &str, event: &HookEvent) -> bool {
    provider == "claude" && event.tool_name.as_deref() == Some("AskUserQuestion")
}

fn codex_command(raw: &Value) -> Option<Value> {
    let turn = raw["turn_id"].as_str().filter(|turn| !turn.is_empty())?;
    let command = raw["tool_input"]["command"].as_str()?;
    (raw["tool_name"] == "Bash").then(|| {
        json!({
            "turn": turn,
            "command": hex_digest(command.as_bytes()),
            "call": raw["tool_use_id"],
        })
    })
}

pub fn hook_report(
    provider: &str,
    event: &HookEvent,
    facts: &dyn SessionFacts,
    producer: Producer,
) -> StatusResult<Option<Value>> {
    let identity = event.session_id.clone();
    let scope = hook_scope(provider, &identity.unwrap_or_else(|| event.status_key()));
    let metadata = Metadata::of(event, facts);
    let Some(interpreted) = status_with(event, &metadata, facts) else {
        let suppressed = json!({
            "v": 1,
            "type": "program_status",
            "scope": scope,
            "request_id": producer.request_id,
            "status": {"state": "clear"},
            "_hook_suppressed": true,
        });
        return Ok(is_internal(event, &metadata, facts).then_some(suppressed));
    };
    let mode = interpreted.mode;
    let Some(mut status) = status_fields(provider, event, mode) else {
        return Ok(None);
    };
    if let Some(title) = &metadata.title {
        status.insert("title".into(), clean_text(title, 192).into());
    }
    let mut context = json!({
        "provider": provider,
        "source_name": producer.host,
        "session_id": event.session_id,
        "agent_id": event.agent_id,
        "cwd": interpreted.cwd,
        "origin": interpreted.origin,
        "t3_link": event.t3_link,
        "display_name": interpreted.display_name,
        "tool_name": event.tool_name,
        "mode": mode,
        "event_name": event.event_name,
        "title": metadata.title,
        "title_source": if metadata.session_title.is_some() { "session" } else { "prompt" },
    });
    if let Value::Object(context) = &mut context {
        context.retain(|_, value| !value.is_null());
        for (key, limit) in CONTEXT_LIMITS {
            if let Some(Value::String(text)) = context.get_mut(key) {
                *text = clean_text(text, limit);
            }
        }
    }
    let status = validate_status(&Value::Object(status))?;
    let is_idle = mode == AgentMode::IdleReady;
    let mut report = json!({
        "v": 1,
        "type": "program_status",
        "scope": scope,
        "request_id": producer.request_id,
        "status": status,
        "context": context,
    });
    if event.event_name == "SessionStart" && event.raw["source"] == "resume" && is_idle {
        report["_idle_resume"] = true.into();
    }
    let ends_question = TURN_EVENTS.contains(&event.event_name.as_str())
        || mode == AgentMode::BlockedError
        || explicit_mode(event).is_some();
    if provider == "codex"
        && let Some(command) = codex_command(&event.raw)
    {
        report["_codex_command"] = command;
    }
    if provider == "claude" {
        add_browser_wait(&mut report, event, mode);
        report["_question_guard"] = json!({
            "tool": "AskUserQuestion",
            "release": is_claude_question(provider, event) || ends_question,
        });
    }
    if let Some(pane_scope) = producer.pane_scope {
        report["_hook_scope"] = report["scope"].take();
        report["scope"] = pane_scope.into();
    }
    if event.event_name == "Notification" {
        report["unless_state"] = "done".into();
    }
    if provider == "codex" && codex_question_tool(event).is_none() && !ends_question {
        report["unless_kind"] = "question".into();
    }
    Ok(Some(report))
}
