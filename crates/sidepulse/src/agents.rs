use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use sidepulse_core::canonical_event_name;

use crate::user_files::UserFiles;

const CODEX_EVENTS: [&str; 11] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "Interrupt",
];
const CLAUDE_EVENTS: [&str; 12] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Notification",
    "PreCompact",
    "PostCompact",
    "SubagentStop",
    "Stop",
    "SessionEnd",
];
const GROK_EVENTS: [&str; 14] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionDenied",
    "Notification",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "StopFailure",
    "SessionEnd",
];
const CURSOR_EVENTS: [&str; 10] = [
    "sessionStart",
    "sessionEnd",
    "beforeSubmitPrompt",
    "preToolUse",
    "beforeShellExecution",
    "afterShellExecution",
    "afterFileEdit",
    "postToolUse",
    "postToolUseFailure",
    "stop",
];
const JUNIE_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "Stop",
    "StopFailure",
    "SessionEnd",
];
const ANTIGRAVITY_EVENTS: [&str; 5] = [
    "SessionStart",
    "PreInvocation",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];
const PLUGIN_TITLE: &str = "// SidePulse status for OpenCode.";
const PLUGIN_MARKER: &str = "// Managed by SidePulse: `sidepulse setup` replaces this file and";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    pub provider: &'static str,
    pub path: PathBuf,
    pub exists: bool,
    pub has_hooks: bool,
    pub events: Vec<String>,
    pub logs: Vec<PathBuf>,
}

impl AgentConfig {
    fn bare(provider: &'static str, path: PathBuf) -> Self {
        Self {
            exists: path.exists(),
            provider,
            path,
            has_hooks: false,
            events: Vec::new(),
            logs: Vec::new(),
        }
    }

    fn with(mut self, hooks: &Hooks) -> Self {
        self.events = hooks.events.iter().cloned().collect();
        self.logs.clone_from(&hooks.logs);
        self.has_hooks = !self.events.is_empty();
        self
    }

    pub fn to_json(&self) -> Value {
        json!({
            "provider": self.provider,
            "config_path": self.path,
            "exists": self.exists,
            "hooks_enabled": self.has_hooks,
            "hook_events": self.events,
            "log_paths": self.logs,
        })
    }
}

#[derive(Default)]
struct Hooks {
    events: BTreeSet<String>,
    logs: Vec<PathBuf>,
}

impl Hooks {
    fn add(&mut self, event: &str, commands: &[&str], home: &Path) {
        self.events.insert(event.to_owned());
        for log in commands.iter().flat_map(|command| logs_of(command, home)) {
            if !self.logs.contains(&log) {
                self.logs.push(log);
            }
        }
    }
}

pub fn expanded(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

fn logs_of(command: &str, home: &Path) -> Vec<PathBuf> {
    static REDIRECT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#">>\s+(?:'([^'"\s]+)'|"([^'"\s]+)"|([^'"\s]+))"#).unwrap());
    let redirected = REDIRECT
        .captures_iter(command)
        .filter_map(|found| found.iter().skip(1).flatten().next())
        .map(|path| path.as_str().to_owned());
    let words = shlex::split(command).unwrap_or_default();
    let named = words.iter().enumerate().filter_map(|(index, word)| {
        if word == "--log" {
            return words.get(index + 1).cloned();
        }
        word.strip_prefix("--log=").map(str::to_owned)
    });
    redirected
        .chain(named)
        .map(|path| expanded(&path, home))
        .collect()
}

fn nested_commands(entry: &Value) -> Vec<&str> {
    let hooks = entry["hooks"].as_array().map(Vec::as_slice);
    hooks
        .unwrap_or_default()
        .iter()
        .filter_map(|hook| hook["command"].as_str())
        .collect()
}

fn is_ours(command: &str) -> bool {
    [
        "sidepulse hook-log",
        "agent-monitor hook-log",
        "hook_entry.py",
    ]
    .iter()
    .any(|part| command.contains(part))
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

fn hook_lists(document: &Value) -> impl Iterator<Item = (&str, &[Value])> {
    document["hooks"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(event, entries)| Some((event.as_str(), entries.as_array()?.as_slice())))
}

fn all_hooks(document: &Value, known: &[&str], home: &Path) -> Hooks {
    let mut hooks = Hooks::default();
    for (event, entries) in hook_lists(document).filter(|(event, _)| known.contains(event)) {
        let commands: Vec<&str> = entries.iter().flat_map(nested_commands).collect();
        hooks.add(event, &commands, home);
    }
    hooks
}

fn codex(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("codex", home.join(".codex/config.toml"));
    let Ok(text) = fs::read_to_string(&config.path) else {
        return config;
    };
    match toml::from_str::<Value>(&text) {
        Ok(document) => {
            let hooks = all_hooks(&document, &CODEX_EVENTS, home);
            AgentConfig {
                has_hooks: document["features"]["hooks"] == true,
                ..config.with(&hooks)
            }
        }
        Err(_) => codex_from_text(config, &text, home),
    }
}

fn codex_from_text(config: AgentConfig, text: &str, home: &Path) -> AgentConfig {
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\[\[hooks\.([A-Za-z0-9_]+)\]\]\s*$").unwrap());
    static COMMAND: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)command\s*=\s*(?:'''(.*?)'''|"([^\n]*?)")"#).unwrap());
    static ENABLED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*hooks\s*=\s*true\s*$").unwrap());
    let mut hooks = Hooks::default();
    let mut is_in_features = false;
    let mut has_hooks = false;
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            is_in_features = line.trim() == "[features]";
        }
        has_hooks |= is_in_features && ENABLED.is_match(line);
        let event = TABLE.captures(line).map(|table| table[1].to_owned());
        if let Some(event) = event.filter(|event| CODEX_EVENTS.contains(&event.as_str())) {
            hooks.add(&event, &[], home);
        }
    }
    for found in COMMAND.captures_iter(text) {
        if let Some(command) = found.iter().skip(1).flatten().next() {
            for log in logs_of(command.as_str(), home) {
                if !hooks.logs.contains(&log) {
                    hooks.logs.push(log);
                }
            }
        }
    }
    AgentConfig {
        has_hooks,
        ..config.with(&hooks)
    }
}

fn claude(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("claude", home.join(".claude/settings.json"));
    let hooks = all_hooks(&read_json(&config.path), &CLAUDE_EVENTS, home);
    config.with(&hooks)
}

fn grok(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("grok", home.join(".grok/hooks/sidepulse.json"));
    let document = read_json(&config.path);
    let mut hooks = Hooks::default();
    for (event, entries) in hook_lists(&document) {
        let event = canonical_event_name(event).filter(|event| GROK_EVENTS.contains(event));
        if let Some(event) = event {
            let commands: Vec<&str> = entries.iter().flat_map(nested_commands).collect();
            hooks.add(event, &commands, home);
        }
    }
    config.with(&hooks)
}

fn cursor(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("cursor", home.join(".cursor/hooks.json"));
    let document = read_json(&config.path);
    let mut hooks = Hooks::default();
    for (event, entries) in hook_lists(&document) {
        let is_managed = |command: &&str| {
            command.contains("sidepulse.cursor_hook")
                || command.contains("agent-monitor hook-log")
                || command.contains("hook_entry.py")
        };
        let commands: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry["command"].as_str())
            .filter(is_managed)
            .collect();
        if CURSOR_EVENTS.contains(&event) && !commands.is_empty() {
            hooks.add(event, &commands, home);
        }
    }
    config.with(&hooks)
}

fn junie(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("junie", home.join(".junie/config.json"));
    let document = read_json(&config.path);
    let mut hooks = Hooks::default();
    for (event, entries) in hook_lists(&document) {
        let commands: Vec<&str> = entries
            .iter()
            .map(nested_commands)
            .filter(|commands| commands.iter().any(|command| is_ours(command)))
            .flatten()
            .collect();
        if JUNIE_EVENTS.contains(&event) && !commands.is_empty() {
            hooks.add(event, &commands, home);
        }
    }
    config.with(&hooks)
}

fn is_antigravity_command(command: &str) -> bool {
    let Some(words) = shlex::split(command) else {
        return false;
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let [_, entry, provider @ .., _, _, _, end, truth] = words.as_slice() else {
        return false;
    };
    let is_entry = *entry == "hook-log" || entry.rsplit('/').next() == Some("hook_entry.py");
    words.len() == 10
        && is_entry
        && *provider == ["--provider", "antigravity", "--event"]
        && words[6] == "--log"
        && (*end, *truth) == (";", "true")
}

fn antigravity(home: &Path) -> AgentConfig {
    let config = AgentConfig::bare("antigravity", home.join(".gemini/config/hooks.json"));
    let document = read_json(&config.path);
    let group = document["sidepulse"]
        .as_object()
        .cloned()
        .unwrap_or_else(Map::new);
    let mut hooks = Hooks::default();
    for event in ANTIGRAVITY_EVENTS {
        let entries = group.get(event).and_then(Value::as_array);
        let is_tool = matches!(event, "PreToolUse" | "PostToolUse");
        let commands: Vec<&str> = entries
            .into_iter()
            .flatten()
            .flat_map(|entry| {
                if is_tool {
                    nested_commands(entry)
                } else {
                    entry["command"].as_str().into_iter().collect()
                }
            })
            .filter(|command| is_antigravity_command(command))
            .collect();
        if !commands.is_empty() {
            hooks.add(event, &commands, home);
        }
    }
    let config = config.with(&hooks);
    AgentConfig {
        has_hooks: config.has_hooks && group.get("enabled") != Some(&Value::Bool(false)),
        ..config
    }
}

fn is_managed_plugin(path: &Path) -> bool {
    if path.is_symlink() || !path.is_file() {
        return false;
    }
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut lines = text.lines();
    lines
        .next()
        .is_some_and(|line| line.starts_with(PLUGIN_TITLE))
        && lines.next() == Some(PLUGIN_MARKER)
}

fn opencode(files: &UserFiles) -> AgentConfig {
    let plugin = files.opencode_plugin();
    let legacy = plugin.with_extension("js");
    let is_there = |path: &Path| path.exists() || path.is_symlink();
    let path = if !is_there(&plugin) && is_there(&legacy) {
        legacy
    } else {
        plugin.clone()
    };
    AgentConfig {
        exists: is_there(&path),
        has_hooks: is_managed_plugin(&plugin),
        ..AgentConfig::bare("opencode", path)
    }
}

pub fn detect_configs(files: &UserFiles) -> Vec<AgentConfig> {
    let home = files.home();
    vec![
        codex(home),
        claude(home),
        grok(home),
        cursor(home),
        junie(home),
        antigravity(home),
        opencode(files),
    ]
}

pub fn grok_log(files: &UserFiles) -> PathBuf {
    let configured = grok(files.home()).logs.into_iter().next();
    configured.unwrap_or_else(|| files.hook_log("grok"))
}
