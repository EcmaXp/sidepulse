use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sidepulse_core::{AgentMode, AwakePolicy, python_round};
use sidepulse_device::battery_diagnostics::BatterySnapshot;

use crate::runtime::{SleepReading, Temperatures};

pub struct Observed<'a> {
    pub at: DateTime<Utc>,
    pub mode: AgentMode,
    pub battery: Option<&'a BatterySnapshot>,
    pub sleep: Option<&'a SleepReading>,
    pub temperatures: Temperatures,
    pub is_lid_closed: Option<bool>,
    pub is_awake_requested: bool,
    pub is_awake_held: bool,
    pub policy: AwakePolicy,
    pub is_battery_low: bool,
    pub min_battery_percent: f64,
    pub is_closed_lid_requested: bool,
    pub is_closed_lid_active: bool,
    pub closed_lid_owner: Option<&'static str>,
}

pub fn display_status(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::WaitingForInput | AgentMode::BlockedError => "Ask",
        AgentMode::Working | AgentMode::ToolRunning | AgentMode::LongTaskProgress => "Working",
        AgentMode::Completed => "Done",
        AgentMode::IdleReady | AgentMode::Unknown => "Idle",
    }
}

fn label(value: Option<bool>, yes: &'static str, no: &'static str) -> &'static str {
    match value {
        Some(true) => yes,
        Some(false) => no,
        None => "unknown",
    }
}

impl Observed<'_> {
    pub fn to_json(&self) -> Value {
        let battery = self.battery;
        let power = |read: fn(&BatterySnapshot) -> f64| {
            battery.map(|battery| python_round(read(battery), 2))
        };
        let text =
            |read: fn(&BatterySnapshot) -> &String| battery.map_or("", |battery| read(battery));
        let sleep = self.sleep.map(|reading| reading.state);
        let is_prevented = sleep.and_then(|state| state.sleep_prevented());
        json!({
            "recorded_at": self.at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "agent_status": self.mode,
            "display_status": display_status(self.mode),
            "cpu_temperature_c": self.temperatures.cpu,
            "case_temperature_c": self.temperatures.case,
            "battery_level": battery.map(|battery| battery.percent),
            "battery_charging": battery.map(|battery| battery.is_charging),
            "battery_charged": battery.map(|battery| battery.is_charged),
            "battery_present": battery.map(|battery| battery.battery_present),
            "battery_power_watts": power(|battery| battery.battery_watts),
            "charger_connected": battery.map(|battery| battery.is_plugged),
            "adapter_connected": battery.map(|battery| battery.adapter_connected),
            "charger_power_watts": power(BatterySnapshot::adapter_power),
            "adapter_watts": battery.map(|battery| battery.adapter_watts),
            "adapter_voltage": power(|battery| battery.adapter_voltage),
            "adapter_current": power(|battery| battery.adapter_current),
            "adapter_name": text(|battery| &battery.adapter_name),
            "adapter_manufacturer": text(|battery| &battery.adapter_manufacturer),
            "adapter_model": text(|battery| &battery.adapter_model),
            "lid_closed": self.is_lid_closed,
            "lid_status": label(self.is_lid_closed, "closed", "open"),
            "sidepulse_keep_awake_requested": self.is_awake_requested,
            "sidepulse_keep_awake_active": self.is_awake_held,
            "sleep_prevention_policy": self.policy,
            "sleep_prevention_battery_safeguard_active": self.is_battery_low,
            "sleep_prevention_min_battery_percent": self.min_battery_percent,
            "sidepulse_closed_lid_awake_requested": self.is_closed_lid_requested,
            "sidepulse_closed_lid_awake_active": self.is_closed_lid_active,
            "sidepulse_closed_lid_awake_owner": self.closed_lid_owner,
            "mac_sleep_prevented": is_prevented,
            "mac_sleep_disabled": sleep.and_then(|state| state.sleep_disabled),
            "mac_prevent_system_sleep": sleep.and_then(|state| state.prevent_system_sleep),
            "mac_prevent_user_idle_system_sleep":
                sleep.and_then(|state| state.prevent_user_idle_system_sleep),
            "mac_prevent_user_idle_display_sleep":
                sleep.and_then(|state| state.prevent_user_idle_display_sleep),
            "mac_user_is_active": sleep.and_then(|state| state.user_is_active),
            "mac_sleep_status": label(is_prevented, "prevented", "allowed"),
            "mac_sleep_error": self.sleep.and_then(|reading| reading.error.as_deref()).unwrap_or(""),
        })
    }
}
