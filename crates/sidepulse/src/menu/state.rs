use std::fmt::Display;

use chrono::{DateTime, TimeZone};
use sidepulse_core::AgentMode;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MenuState {
    #[default]
    Idle,
    Working,
    Done,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Spin,
    Pulse,
}

impl MenuState {
    pub fn of(mode: AgentMode) -> Self {
        match mode {
            AgentMode::WaitingForInput | AgentMode::BlockedError => Self::Ask,
            AgentMode::Working | AgentMode::ToolRunning | AgentMode::LongTaskProgress => {
                Self::Working
            }
            AgentMode::Completed => Self::Done,
            AgentMode::IdleReady | AgentMode::Unknown => Self::Idle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Working => "Working",
            Self::Done => "Done",
            Self::Ask => "Ask",
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Idle => "circle",
            Self::Working => "arrow.triangle.2.circlepath",
            Self::Done => "checkmark.circle",
            Self::Ask => "questionmark.circle",
        }
    }

    pub fn motion(self) -> Option<Motion> {
        match self {
            Self::Working => Some(Motion::Spin),
            Self::Ask => Some(Motion::Pulse),
            Self::Idle | Self::Done => None,
        }
    }

    pub fn description(self, has_failed_output: bool) -> String {
        let failure = if has_failed_output {
            " \u{2014} LED output failed"
        } else {
            ""
        };
        format!("SidePulse Agent Monitor: {}{failure}", self.label())
    }
}

pub fn log_line<Zone: TimeZone<Offset: Display>>(at: &DateTime<Zone>, message: &str) -> String {
    format!("{} {message}", at.format("%Y-%m-%dT%H:%M:%S%:z"))
}

#[derive(Debug, Default)]
pub struct StateLog {
    current: MenuState,
}

impl StateLog {
    pub fn current(&self) -> MenuState {
        self.current
    }

    pub fn change_to(&mut self, state: MenuState) -> Option<String> {
        let is_new = self.current != state;
        self.current = state;
        is_new.then(|| format!("state={}", state.label()))
    }
}
