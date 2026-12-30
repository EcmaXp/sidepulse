use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{python_round, python_time};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    IdleReady,
    Working,
    ToolRunning,
    WaitingForInput,
    LongTaskProgress,
    BlockedError,
    Completed,
    Unknown,
}

impl AgentMode {
    pub const ALL: [Self; 8] = [
        Self::IdleReady,
        Self::Working,
        Self::ToolRunning,
        Self::WaitingForInput,
        Self::LongTaskProgress,
        Self::BlockedError,
        Self::Completed,
        Self::Unknown,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::IdleReady => "idle_ready",
            Self::Working => "working",
            Self::ToolRunning => "tool_running",
            Self::WaitingForInput => "waiting_for_input",
            Self::LongTaskProgress => "long_task_progress",
            Self::BlockedError => "blocked_error",
            Self::Completed => "completed",
            Self::Unknown => "unknown",
        }
    }
    pub fn priority(self) -> u8 {
        match self {
            Self::BlockedError => 1,
            Self::WaitingForInput => 2,
            Self::ToolRunning => 3,
            Self::LongTaskProgress => 4,
            Self::Working => 5,
            Self::Completed => 6,
            Self::IdleReady => 7,
            Self::Unknown => 99,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::IdleReady => "Idle / Ready",
            Self::Working => "Working",
            Self::ToolRunning => "Tool Running",
            Self::WaitingForInput => "Waiting for Input",
            Self::LongTaskProgress => "Long Task Progress",
            Self::BlockedError => "Blocked / Error",
            Self::Completed => "Completed",
            Self::Unknown => "Unknown",
        }
    }

    pub fn counts_active(self) -> bool {
        !matches!(self, Self::Completed | Self::IdleReady)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookEvent {
    pub provider: String,
    pub logged_at: DateTime<Utc>,
    pub event_name: String,
    pub raw: Value,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub agent_id: Option<String>,
    pub cwd: Option<String>,
    pub tool_name: Option<String>,
    pub message: Option<String>,
    pub origin: Option<String>,
    pub t3_link: Option<String>,
}

impl HookEvent {
    pub fn status_key(&self) -> String {
        if let Some(id) = &self.agent_id {
            format!("{}:agent:{id}", self.provider)
        } else if let Some(id) = &self.session_id {
            format!("{}:session:{id}", self.provider)
        } else {
            format!("{}:unknown", self.provider)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub provider: String,
    pub agent_id: String,
    pub display_name: String,
    pub mode: AgentMode,
    pub updated_at: DateTime<Utc>,
    pub event_name: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub tool_name: Option<String>,
    pub message: Option<String>,
    pub origin: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t3_link: Option<String>,
}

impl AgentStatus {
    pub fn age_seconds(&self, now: DateTime<Utc>) -> f64 {
        let micros = now.timestamp_micros() - self.updated_at.timestamp_micros();
        (micros as f64 / 1e6).max(0.0)
    }

    pub fn to_json(&self, now: DateTime<Utc>) -> Value {
        let mut row = serde_json::json!({
            "provider": self.provider,
            "agent_id": self.agent_id,
            "display_name": self.display_name,
            "mode": self.mode,
            "mode_label": self.mode.label(),
            "priority": self.mode.priority(),
            "updated_at": python_time(self.updated_at),
            "age_seconds": python_round(self.age_seconds(now), 3),
            "event_name": self.event_name,
            "session_id": self.session_id,
            "cwd": self.cwd,
            "tool_name": self.tool_name,
            "message": self.message,
            "origin": self.origin,
            "stale": self.stale,
        });
        for (key, value) in [
            ("seq", self.seq.map(Value::from)),
            ("session_link", self.session_link.clone().map(Value::from)),
            ("t3_link", self.t3_link.clone().map(Value::from)),
        ] {
            if let Some(value) = value {
                row[key] = value;
            }
        }
        row
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregateStatus {
    pub mode: AgentMode,
    pub active_count: usize,
    pub stale_count: usize,
    pub representative: Option<AgentStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorSnapshot {
    pub aggregate: AggregateStatus,
    pub statuses: Vec<AgentStatus>,
    pub stale_statuses: Vec<AgentStatus>,
    pub collected_at: DateTime<Utc>,
}
