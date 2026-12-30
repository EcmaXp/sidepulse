use std::cmp::Ordering;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::{AgentMode, AgentStatus, AggregateStatus, MonitorSnapshot, ProgramState, python_time};

const COMPLETED_VISIBLE_SECONDS: f64 = 1200.0;

fn by_urgency(left: &AgentStatus, right: &AgentStatus) -> Ordering {
    left.mode
        .priority()
        .cmp(&right.mode.priority())
        .then_with(|| right.updated_at.cmp(&left.updated_at))
        .then_with(|| left.agent_id.cmp(&right.agent_id))
}

impl ProgramState {
    pub fn snapshot(&self, now: DateTime<Utc>, session_timeout_seconds: f64) -> MonitorSnapshot {
        let now_seconds = now.timestamp_micros() as f64 / 1e6;
        let rows = self.statuses((now_seconds - session_timeout_seconds) * 1000.0);
        let is_any_active = rows.iter().any(|row| row.mode.counts_active());
        let mut statuses = Vec::new();
        let mut stale_statuses = Vec::new();
        for mut row in rows {
            let age = row.age_seconds(now);
            if row.mode != AgentMode::Completed {
                if row.stale {
                    stale_statuses.push(row);
                } else {
                    statuses.push(row);
                }
            } else if !row.stale && !is_any_active && age <= COMPLETED_VISIBLE_SECONDS {
                statuses.push(row);
            } else if age <= session_timeout_seconds {
                row.stale = true;
                stale_statuses.push(row);
            }
        }
        statuses.sort_by(by_urgency);
        let representative = statuses.first().cloned();
        MonitorSnapshot {
            aggregate: AggregateStatus {
                mode: representative
                    .as_ref()
                    .map_or(AgentMode::IdleReady, |status| status.mode),
                active_count: statuses
                    .iter()
                    .filter(|status| status.mode.counts_active())
                    .count(),
                stale_count: stale_statuses.len(),
                representative,
            },
            statuses,
            stale_statuses,
            collected_at: now,
        }
    }
}

impl MonitorSnapshot {
    pub fn to_json(&self) -> Value {
        let now = self.collected_at;
        let rows = |statuses: &[AgentStatus]| {
            statuses
                .iter()
                .map(|status| status.to_json(now))
                .collect::<Vec<_>>()
        };
        json!({
            "collected_at": python_time(now),
            "sources": [],
            "aggregate": {
                "mode": self.aggregate.mode,
                "mode_label": self.aggregate.mode.label(),
                "active_count": self.aggregate.active_count,
                "stale_count": self.aggregate.stale_count,
                "representative": self.aggregate.representative.as_ref().map(|status| status.to_json(now)),
            },
            "statuses": rows(&self.statuses),
            "stale_statuses": rows(&self.stale_statuses),
        })
    }
}
