use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sidepulse_core::{StatusError, StatusResult};

pub trait LedWriter: Send + Sync {
    fn write(&self, program: &str, target: &str) -> StatusResult<String>;
}

pub struct NoLeds;

impl LedWriter for NoLeds {
    fn write(&self, _program: &str, _target: &str) -> StatusResult<String> {
        Err(StatusError::new(
            "This service only observes and writes no LED",
        ))
    }
}

struct Outputs {
    is_enabled: bool,
    is_keeping_awake: bool,
    ui_pause_until: Instant,
    manual_pause_until: Instant,
    battery_preview_until: Instant,
}

pub struct OutputCommands {
    writer: Mutex<Box<dyn LedWriter>>,
    outputs: Mutex<Outputs>,
}

fn refuse<T>(message: &str) -> StatusResult<T> {
    Err(StatusError::new(message))
}

fn duration(command: &Value, name: &str, default: f64) -> StatusResult<Duration> {
    let seconds = match command.get(name) {
        None => Some(default),
        Some(value) => value.as_f64(),
    };
    match seconds {
        Some(seconds) if (0.0..=3600.0).contains(&seconds) => Ok(Duration::from_secs_f64(seconds)),
        _ => refuse("Invalid output control duration"),
    }
}

fn switch(command: &Value, name: &str, current: bool, error: &str) -> StatusResult<bool> {
    match command.get(name) {
        None => Ok(current),
        Some(value) => value.as_bool().ok_or_else(|| StatusError::new(error)),
    }
}

impl OutputCommands {
    pub fn new(writer: impl LedWriter + 'static) -> Self {
        let now = Instant::now();
        Self {
            writer: Mutex::new(Box::new(writer)),
            outputs: Mutex::new(Outputs {
                is_enabled: true,
                is_keeping_awake: true,
                ui_pause_until: now,
                manual_pause_until: now,
                battery_preview_until: now,
            }),
        }
    }

    fn outputs(&self) -> MutexGuard<'_, Outputs> {
        self.outputs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_paused(&self) -> bool {
        let outputs = self.outputs();
        let now = Instant::now();
        !outputs.is_enabled || now < outputs.ui_pause_until.max(outputs.manual_pause_until)
    }

    pub fn is_battery_previewed(&self) -> bool {
        Instant::now() < self.outputs().battery_preview_until
    }

    pub fn info(&self) -> Map<String, Value> {
        let outputs = self.outputs();
        let info = json!({
            "output_errors": {},
            "outputs_enabled": outputs.is_enabled,
            "devices": [],
            "runtime": {
                "battery": null,
                "keep_awake_enabled": outputs.is_keeping_awake,
                "keep_awake_active": false,
                "closed_lid_awake_active": false,
                "battery_safeguard_active": false,
                "lid_closed": null,
                "app_update": {},
            },
        });
        match info {
            Value::Object(info) => info,
            _ => Map::new(),
        }
    }

    pub fn is_command(kind: &str) -> bool {
        matches!(
            kind,
            "output_control"
                | "write_led"
                | "play_lid_animation"
                | "service_stop"
                | "t3_report"
                | "t3_diagnostics"
        )
    }

    pub fn handle(&self, command: &Value) -> StatusResult<Value> {
        if command["v"].as_u64() != Some(1) {
            return refuse("Unsupported protocol version");
        }
        match command["type"].as_str() {
            Some("output_control") => self.control(command),
            Some("write_led") => self.write_led(command),
            Some("service_stop") => Ok(json!({"ok": true})),
            _ => refuse("Unsupported daemon command"),
        }
    }

    fn control(&self, command: &Value) -> StatusResult<Value> {
        let mut outputs = self.outputs();
        let is_enabled = switch(
            command,
            "enabled",
            outputs.is_enabled,
            "Invalid output enabled value",
        )?;
        let pause = duration(command, "pause_seconds", 0.0)?;
        let preview = duration(command, "battery_preview_seconds", 0.0)?;
        outputs.is_keeping_awake = switch(
            command,
            "keep_awake_enabled",
            outputs.is_keeping_awake,
            "Invalid keep awake enabled value",
        )?;
        outputs.is_enabled = is_enabled;
        let now = Instant::now();
        if command.get("pause_seconds").is_some() {
            outputs.ui_pause_until = now + pause;
        }
        if command.get("battery_preview_seconds").is_some() {
            outputs.battery_preview_until = now + preview;
        }
        Ok(json!({"ok": true, "output_errors": {}}))
    }

    fn write_led(&self, command: &Value) -> StatusResult<Value> {
        let hold = duration(command, "hold_seconds", 1.5)?;
        let (Some(program), Some(target)) = (
            command["program"].as_str(),
            command["target"]
                .as_str()
                .filter(|target| !target.is_empty()),
        ) else {
            return refuse("Invalid LED write command");
        };
        let writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let target = writer.write(program, target)?;
        self.outputs().manual_pause_until = Instant::now() + hold;
        Ok(json!({"ok": true, "target": target}))
    }
}
