use std::collections::HashSet;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sidepulse_core::{AgentStatus, ProcessInfo, is_junie_process};

use crate::menu::TerminalApp;
use crate::session_files::recent_lines;

const JUNIE_LINES: usize = 5000;
const CLAUDE_NAMES: [&str; 2] = ["claude", "claude-code"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOwner {
    pub is_ours: bool,
    pub tty: String,
    pub started_ms: i64,
}

pub trait ProcessTable {
    fn ancestry(&self, pid: u32) -> Vec<ProcessInfo>;
    fn terminal_owner(&self, pid: u32) -> Option<TerminalOwner>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTerminal {
    pub app: Option<TerminalApp>,
    pub tty: String,
}

fn app_of(ancestors: &[ProcessInfo]) -> Option<TerminalApp> {
    ancestors.iter().find_map(|process| {
        let command = process.command.to_lowercase();
        let has = |part: &str| command.contains(part);
        if has("/terminal.app/") {
            Some(TerminalApp::Terminal)
        } else if has("/iterm.app/") || has("/iterm2.app/") {
            Some(TerminalApp::ITerm)
        } else if has("/ghostty.app/") {
            Some(TerminalApp::Ghostty)
        } else {
            None
        }
    })
}

fn is_terminal(tty: &str) -> bool {
    let number = tty.strip_prefix("/dev/ttys").unwrap_or_default();
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn terminal_of(
    pid: u32,
    logged_ms: i64,
    is_agent: impl Fn(&ProcessInfo) -> bool,
    processes: &dyn ProcessTable,
) -> Option<LiveTerminal> {
    let ancestry = processes.ancestry(pid);
    let (agent, ancestors) = ancestry.split_first()?;
    let owner = processes.terminal_owner(pid)?;
    let is_right = is_agent(agent)
        && owner.is_ours
        && owner.started_ms / 1000 <= logged_ms / 1000
        && is_terminal(&owner.tty);
    is_right.then(|| LiveTerminal {
        app: app_of(ancestors),
        tty: owner.tty,
    })
}

fn is_claude(process: &ProcessInfo) -> bool {
    let name = process.comm.rsplit('/').next().unwrap_or_default();
    CLAUDE_NAMES.contains(&name.to_lowercase().as_str())
}

fn claude_terminal(
    session: &str,
    config: &Path,
    processes: &dyn ProcessTable,
) -> Option<LiveTerminal> {
    let files = fs::read_dir(config.join("sessions")).ok()?.flatten();
    let mut found: Vec<(i64, u32)> = files
        .filter_map(|entry| {
            let path = entry.path();
            let pid: u32 = path.file_stem()?.to_str()?.parse().ok()?;
            if path.extension()? != "json" {
                return None;
            }
            let row: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            let is_this = row["sessionId"] == session && row["pid"].as_u64() == Some(pid.into());
            let started_ms = row["startedAt"].as_i64()?;
            (is_this && pid > 1).then_some((started_ms, pid))
        })
        .collect();
    found.sort_unstable();
    found
        .into_iter()
        .find_map(|(started_ms, pid)| terminal_of(pid, started_ms, is_claude, processes))
}

fn junie_terminal(session: &str, log: &Path, processes: &dyn ProcessTable) -> Option<LiveTerminal> {
    let mut gone: HashSet<u32> = HashSet::new();
    for line in recent_lines(log, JUNIE_LINES).ok()?.iter().rev() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let pid = row["sidepulse_junie_process_id"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok());
        if row["session_id"] != session {
            let has_session = row["session_id"].as_str().is_some_and(|id| !id.is_empty());
            gone.extend(pid.filter(|_| has_session));
            continue;
        }
        if row["hook_event_name"] == "SessionEnd" {
            gone.insert(pid?);
            continue;
        }
        let Some(pid) = pid.filter(|pid| *pid > 1 && !gone.contains(pid)) else {
            continue;
        };
        let logged_at = row["logged_at"].as_str().unwrap_or_default();
        let logged_at = DateTime::parse_from_rfc3339(logged_at)
            .map_or(DateTime::<Utc>::MIN_UTC, |time| time.with_timezone(&Utc));
        let logged_ms = logged_at.timestamp_millis();
        let terminal = terminal_of(pid, logged_ms, is_junie_process, processes);
        if terminal.is_some() {
            return terminal;
        }
        gone.insert(pid);
    }
    None
}

pub fn live_terminal(
    status: &AgentStatus,
    claude_config: &Path,
    junie_log: &Path,
    processes: &dyn ProcessTable,
) -> Option<LiveTerminal> {
    let session = status.session_id.as_deref().filter(|id| !id.is_empty())?;
    match status.provider.to_lowercase().as_str() {
        "claude" => claude_terminal(session, claude_config, processes),
        "junie" => junie_terminal(session, junie_log, processes),
        _ => None,
    }
}
