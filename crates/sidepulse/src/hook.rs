use std::cell::OnceCell;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sidepulse_core::{
    ProcessInfo, Producer, detect_origin, event_of_line, hook_line, hook_report, is_junie_process,
    is_t3_link, is_truthy, normalize_antigravity_payload, normalize_cursor_payload,
    origin_from_processes, parse_hook_line, route_provider, status_audit_record, status_of_event,
};

use crate::agents::grok_log;
use crate::herdr::current_pane_scope;
use crate::session_files::{SessionFiles, recent_lines};
use crate::user_files::{UserFiles, expanded};

const JUNIE_LINES: usize = 200;
const JUNIE_KEYS: [&str; 3] = ["session_id", "cwd", "project_path"];
const MAX_ENVIRONMENT_ID: u64 = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCall {
    pub provider: String,
    pub log: PathBuf,
    pub event: Option<String>,
}

pub struct HookWorld<'a> {
    pub env: HashMap<String, String>,
    pub files: UserFiles,
    pub now: DateTime<Utc>,
    pub host: String,
    pub request_id: String,
    pub ancestry: &'a dyn Fn() -> Vec<ProcessInfo>,
    pub send: &'a dyn Fn(&Value),
}

impl HookCall {
    pub fn answer(&self) -> Option<&'static str> {
        let is_before_tool = self.event.as_deref() == Some("PreToolUse");
        (self.provider == "antigravity").then_some(if is_before_tool {
            r#"{"decision":"allow"}"#
        } else {
            "{}"
        })
    }
}

pub fn append_line(path: &Path, row: &Value) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(format!("{row}\n").as_bytes())
}

fn object_of(text: &str) -> Value {
    serde_json::from_str(text)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn is_filled(payload: &Value, key: &str) -> bool {
    is_truthy(&payload[key])
}

struct Hook<'a> {
    call: &'a HookCall,
    world: &'a HookWorld<'a>,
    ancestry: OnceCell<Vec<ProcessInfo>>,
}

impl Hook<'_> {
    fn ancestry(&self) -> &[ProcessInfo] {
        self.ancestry.get_or_init(self.world.ancestry)
    }

    fn payload(&self, text: &str) -> Option<String> {
        let event = self.call.event.as_deref();
        Some(match (self.call.provider.as_str(), event) {
            ("antigravity", event) => {
                let raw: Value = serde_json::from_str(text).ok()?;
                normalize_antigravity_payload(event, &raw)?.to_string()
            }
            ("cursor", Some(event)) if !event.is_empty() => {
                normalize_cursor_payload(event, &object_of(text)).to_string()
            }
            ("junie", _) => self.junie_payload(object_of(text)).to_string(),
            _ => text.to_owned(),
        })
    }

    fn junie_payload(&self, mut payload: Value) -> Value {
        let process = self
            .ancestry()
            .iter()
            .find(|info| is_junie_process(info))
            .map(|info| info.pid);
        if let Some(process) = process {
            let origin = origin_from_processes("junie", self.ancestry());
            if let Some(origin) = origin.filter(|_| payload.get("agent_origin").is_none()) {
                add_origin(&mut payload, &origin);
            }
            if payload.get("sidepulse_junie_process_id").is_none() {
                payload["sidepulse_junie_process_id"] = process.into();
            }
        }
        if is_filled(&payload, "session_id") && is_filled(&payload, "cwd") {
            return payload;
        }
        if let Some(context) = junie_context(&self.call.log, process) {
            for key in JUNIE_KEYS {
                if payload.get(key).is_none() && !context[key].is_null() {
                    payload[key] = context[key].clone();
                }
            }
        }
        payload
    }

    fn annotate(&self, provider: &str, line: &mut Value) {
        let target = if line["event"].is_object() {
            &mut line["event"]
        } else {
            line
        };
        if target.get("agent_origin").is_none() && target.get("agentOrigin").is_none() {
            let origin = detect_origin(provider, &self.world.env, || self.ancestry().to_vec());
            add_origin(target, &origin);
        }
        if target.get("t3_link").is_none()
            && let Some(link) = t3_link(&self.world.env, self.world.files.home())
        {
            target["t3_link"] = link.into();
        }
    }

    fn report(&self, provider: &str, line: &Value) -> Option<Value> {
        let facts = SessionFiles::new(self.world.files.home());
        let event = parse_hook_line(provider, line, self.world.now)?;
        let producer = Producer {
            host: self.world.host.clone(),
            request_id: self.world.request_id.clone(),
            pane_scope: current_pane_scope(&self.world.env).ok()?,
        };
        hook_report(provider, &event, &facts, producer).ok()?
    }

    fn audit(&self, provider: &str, line: &Value) {
        let facts = SessionFiles::new(self.world.files.home());
        if let Some(event) = parse_hook_line(provider, line, self.world.now) {
            let status = status_of_event(&event, &facts);
            let row = status_audit_record(&event, status.as_ref(), self.world.now);
            let _ = append_line(&self.world.files.audit(), &row);
        }
    }
}

fn add_origin(payload: &mut Value, origin: &sidepulse_core::AgentOrigin) {
    payload["agent_origin"] = origin.label.as_str().into();
    payload["agent_origin_kind"] = origin.kind.as_str().into();
    payload["agent_origin_source"] = origin.source.as_str().into();
    payload["agent_origin_confidence"] = origin.confidence.as_str().into();
}

fn junie_context(log: &Path, process: Option<u32>) -> Option<Value> {
    let rows: Vec<Value> = recent_lines(log, JUNIE_LINES)
        .ok()?
        .iter()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| is_filled(row, "session_id"))
        .collect();
    let of_process = process.and_then(|process| {
        rows.iter()
            .find(|row| row["sidepulse_junie_process_id"] == process)
    });
    of_process.or(rows.first()).cloned()
}

fn clean_label(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

fn quoted(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn t3_link(env: &HashMap<String, String>, home: &Path) -> Option<String> {
    let thread = clean_label(env.get("T3CODE_THREAD_ID")?)?;
    let folder = env
        .get("T3CODE_HOME")
        .map(|folder| folder.trim())
        .filter(|folder| !folder.is_empty())
        .map_or_else(
            || home.join(".t3"),
            |folder| expanded(Path::new(folder), home),
        );
    let mut id = String::new();
    File::open(folder.join("userdata/environment-id"))
        .ok()?
        .take(MAX_ENVIRONMENT_ID * 4 + 1)
        .read_to_string(&mut id)
        .ok()?;
    if id.chars().count() as u64 > MAX_ENVIRONMENT_ID {
        return None;
    }
    let environment = clean_label(&id)?;
    let link = format!(
        "t3code://threads/{}/{}",
        quoted(&environment),
        quoted(&thread)
    );
    is_t3_link(&link).then_some(link)
}

fn is_socket_disabled(env: &HashMap<String, String>) -> bool {
    env.get("SIDEPULSE_DISABLE_EVENT_SOCKET")
        .is_some_and(|value| matches!(value.to_lowercase().as_str(), "1" | "true" | "yes"))
}

pub fn log_hook(call: &HookCall, input: &[u8], world: &HookWorld<'_>) {
    let hook = Hook {
        call,
        world,
        ancestry: OnceCell::new(),
    };
    let text = String::from_utf8_lossy(input);
    let Some(payload) = hook.payload(&text) else {
        return;
    };
    let mut line = hook_line(&call.provider, &payload, world.now);
    let provider = route_provider(&call.provider, event_of_line(&call.provider, &line)).to_owned();
    hook.annotate(&provider, &mut line);
    let log = if provider == call.provider {
        call.log.clone()
    } else {
        grok_log(&world.files)
    };
    let _ = append_line(&log, &line);
    hook.audit(&provider, &line);
    if !is_socket_disabled(&world.env)
        && let Some(report) = hook.report(&provider, &line)
    {
        (world.send)(&report);
    }
}
