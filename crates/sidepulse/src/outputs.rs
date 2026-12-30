use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use sidepulse_core::{AgentMode, StatusError, StatusResult};
use sidepulse_device::animations::program_for_style;
use sidepulse_device::battery::{BatteryState, program_for_battery};
use sidepulse_device::battery_diagnostics::BatterySnapshot;
use sidepulse_device::usb::DotAddress;
use sidepulse_device::{
    apply_brightness, led_count_for_target, normalize_led_text, program_for_mode, validate_led_text,
};

use crate::settings::{LedDisplay, LocalTime, Settings, default_lid_animation};
use crate::stop::StopFlag;

const BATTERY_TRANSITION_MS: u32 = 360;
const STOPPING: &str = "The service is stopping";
const AFTER_ANIMATION: Duration = Duration::from_millis(150);

pub trait LedWriter: Send {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String>;
}

pub trait SettingsStore: Send + Sync {
    fn load(&self) -> Arc<Settings>;
    fn save_devices(&self, devices: &[crate::settings::DeviceSetting]) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub monotonic: Duration,
    pub unix_ms: u64,
    pub local: LocalTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub root: String,
    pub target: String,
    pub reason: String,
    pub device_id: Option<String>,
    pub model: String,
    pub version: String,
    pub serial: String,
    pub connection: String,
    pub led_count: Option<usize>,
}

impl Device {
    pub fn id(&self) -> &str {
        self.device_id.as_deref().unwrap_or(&self.root)
    }

    fn leds(&self) -> usize {
        if DotAddress::is_selector(&self.target) {
            self.led_count.unwrap_or(2)
        } else {
            led_count_for_target(Path::new(&self.target))
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "root": self.root,
            "target": self.target,
            "reason": self.reason,
            "device_id": self.device_id,
            "model": self.model,
            "version": self.version,
            "serial": self.serial,
            "connection": self.connection,
            "led_count": self.led_count,
        })
    }
}

#[derive(Debug, Clone)]
struct OutputState {
    is_enabled: bool,
    is_keep_awake_enabled: bool,
    ui_pause_until: Duration,
    manual_pause_until: Duration,
    battery_preview_until: Duration,
    animation_until: Duration,
    is_lid_frame_held: bool,
    devices: Vec<Device>,
    programs: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
}

pub struct Outputs {
    writer: Mutex<Box<dyn LedWriter>>,
    state: Mutex<OutputState>,
    store: Arc<dyn SettingsStore>,
    stop: StopFlag,
}

pub struct Scene<'a> {
    pub mode: AgentMode,
    pub battery: Option<&'a BatterySnapshot>,
    pub may_hold_lid_frame: bool,
}

struct Write {
    device_id: String,
    target: String,
    program: Result<String, String>,
}

fn refuse<T>(message: &str) -> StatusResult<T> {
    Err(StatusError::new(message))
}

fn battery_program(battery: &BatterySnapshot, leds: usize, brightness: u8) -> String {
    let state = BatteryState {
        percent: battery.percent,
        is_plugged: battery.is_plugged,
        is_charging: battery.is_charging,
        is_charged: battery.is_charged,
        adapter_watts: battery.adapter_power(),
        full_charge_watts: battery.full_charge_watts,
    };
    program_for_battery(state, leds, BATTERY_TRANSITION_MS, brightness)
}

fn seconds(command: &Value, name: &str, default: f64) -> StatusResult<Duration> {
    let value = command.get(name).map_or(Some(default), Value::as_f64);
    match value {
        Some(value) if (0.0..=3600.0).contains(&value) => Ok(Duration::from_secs_f64(value)),
        _ => refuse("Invalid output control duration"),
    }
}

fn switch(command: &Value, name: &str, current: bool, error: &str) -> StatusResult<bool> {
    match command.get(name) {
        None => Ok(current),
        Some(value) => value.as_bool().ok_or_else(|| StatusError::new(error)),
    }
}

impl Outputs {
    pub fn new(writer: Box<dyn LedWriter>, store: Arc<dyn SettingsStore>) -> Self {
        Self {
            writer: Mutex::new(writer),
            store,
            stop: StopFlag::default(),
            state: Mutex::new(OutputState {
                is_enabled: true,
                is_keep_awake_enabled: true,
                ui_pause_until: Duration::ZERO,
                manual_pause_until: Duration::ZERO,
                battery_preview_until: Duration::ZERO,
                animation_until: Duration::ZERO,
                is_lid_frame_held: false,
                devices: Vec::new(),
                programs: BTreeMap::new(),
                errors: BTreeMap::new(),
            }),
        }
    }

    fn writer(&self) -> MutexGuard<'_, Box<dyn LedWriter>> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn state(&self) -> MutexGuard<'_, OutputState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stop(&self) -> &StopFlag {
        &self.stop
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.store.load()
    }

    pub fn devices(&self) -> Vec<Device> {
        self.state().devices.clone()
    }

    pub fn set_devices(&self, devices: Vec<Device>) {
        self.state().devices = devices;
    }

    pub fn save_devices(&self, devices: &[crate::settings::DeviceSetting]) -> Result<(), String> {
        self.store.save_devices(devices)
    }

    pub fn is_keep_awake_enabled(&self) -> bool {
        self.state().is_keep_awake_enabled
    }

    pub fn battery_preview_until(&self) -> Duration {
        self.state().battery_preview_until
    }

    pub fn preview_battery_until(&self, until: Duration) {
        self.state().battery_preview_until = until;
    }

    pub fn hold_lid_frame(&self, is_held: bool) {
        self.state().is_lid_frame_held = is_held;
    }

    pub fn info(&self) -> Value {
        let state = self.state();
        json!({
            "output_errors": state.errors,
            "outputs_enabled": state.is_enabled,
            "devices": state.devices.iter().map(Device::to_json).collect::<Vec<_>>(),
        })
    }

    pub fn sync(&self, scene: &Scene, now: Now) {
        let mut writer = self.writer();
        let settings = self.settings();
        let is_dark = settings.dark_hours.is_active(now.local);
        let writes = {
            let mut state = self.state();
            if !state.is_live(is_dark, scene, now.monotonic) {
                return;
            }
            state.planned(&settings, scene, is_dark, now.monotonic)
        };
        for write in writes {
            if self.stop.is_requested() {
                return;
            }
            let result = write
                .program
                .and_then(|program| writer.write(&program, &write.target).map(|_| program));
            let mut state = self.state();
            match result {
                Ok(program) => {
                    state.errors.remove(&write.device_id);
                    state.programs.insert(write.target, program);
                }
                Err(error) => {
                    state.errors.insert(write.device_id, error);
                }
            }
        }
    }

    pub fn play_lid_animation(&self, is_closed: bool, now: Now) {
        self.play(is_closed, None, now);
    }

    fn play(&self, is_closed: bool, given: Option<(String, Duration)>, now: Now) {
        let mut writer = self.writer();
        let settings = self.settings();
        let devices = {
            let state = self.state();
            let is_paused = now.monotonic < state.ui_pause_until.max(state.manual_pause_until);
            if !state.is_enabled || is_paused || settings.dark_hours.is_active(now.local) {
                return;
            }
            state.devices.clone()
        };
        let lid_state = if is_closed { "lid_closed" } else { "lid_open" };
        let is_preset = matches!(settings.animation_id(lid_state), "lid-closed" | "lid-open");
        let (given, duration) = match given {
            Some((program, duration)) => (Some(program), duration),
            None if is_preset => {
                let default = default_lid_animation(is_closed).duration_seconds;
                (None, Duration::from_secs_f64(default))
            }
            None => {
                let chosen = settings.lid_animation(is_closed).duration_seconds;
                (None, Duration::from_secs_f64(chosen))
            }
        };
        for device in devices {
            if self.stop.is_requested() {
                return;
            }
            if settings.display_of(device.id()) == LedDisplay::Custom {
                continue;
            }
            let brightness = settings.brightness_of(device.id());
            let program = match &given {
                Some(program) => Ok(apply_brightness(program, brightness)),
                None => {
                    let (style, custom) = settings.animation(lid_state);
                    program_for_style(
                        AgentMode::IdleReady,
                        device.leds(),
                        brightness,
                        style,
                        custom,
                    )
                    .map_err(|error| error.to_string())
                }
            };
            let result = program.and_then(|program| writer.write(&program, &device.target));
            let mut state = self.state();
            match result {
                Ok(_) => {
                    state.programs.remove(&device.target);
                }
                Err(error) => {
                    state.errors.insert(device.id().to_owned(), error);
                }
            }
        }
        self.state().animation_until = now.monotonic + duration + AFTER_ANIMATION;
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

    pub fn handle(&self, command: &Value, now: Now) -> StatusResult<Value> {
        if command["v"].as_u64() != Some(1) {
            return refuse("Unsupported protocol version");
        }
        match command["type"].as_str() {
            Some("output_control") => self.control(command, now),
            Some("write_led") => self.write_led(command, now),
            Some("play_lid_animation") => self.preview_lid_animation(command, now),
            Some("service_stop") => Ok(json!({"ok": true})),
            _ => refuse("Unsupported daemon command"),
        }
    }

    fn control(&self, command: &Value, now: Now) -> StatusResult<Value> {
        let mut writer = self.writer();
        let (is_enabled, devices) = {
            let mut state = self.state();
            let is_enabled = switch(
                command,
                "enabled",
                state.is_enabled,
                "Invalid output enabled value",
            )?;
            let pause = seconds(command, "pause_seconds", 0.0)?;
            let preview = seconds(command, "battery_preview_seconds", 0.0)?;
            state.is_keep_awake_enabled = switch(
                command,
                "keep_awake_enabled",
                state.is_keep_awake_enabled,
                "Invalid keep awake enabled value",
            )?;
            state.is_enabled = is_enabled;
            if command.get("pause_seconds").is_some() {
                state.ui_pause_until = now.monotonic + pause;
            }
            if command.get("battery_preview_seconds").is_some() {
                state.battery_preview_until = now.monotonic + preview;
            }
            (is_enabled, state.devices.clone())
        };
        if !is_enabled {
            let is_dark = self.settings().dark_hours.is_active(now.local);
            for device in devices {
                if self.stop.is_requested() {
                    return refuse(STOPPING);
                }
                let program = if is_dark {
                    "off".to_owned()
                } else {
                    program_for_mode(AgentMode::IdleReady, device.leds(), 255)
                };
                let result = writer.write(&program, &device.target);
                let mut state = self.state();
                match result {
                    Ok(_) => state.errors.remove(device.id()),
                    Err(error) => state.errors.insert(device.id().to_owned(), error),
                };
            }
            self.state().programs.clear();
        }
        Ok(json!({"ok": true, "output_errors": self.state().errors}))
    }

    fn preview_lid_animation(&self, command: &Value, now: Now) -> StatusResult<Value> {
        let is_closed = match command["kind"].as_str() {
            Some("closed") => true,
            Some("open") => false,
            _ => return refuse("Invalid lid animation"),
        };
        let given = match &command["program"] {
            Value::Null => None,
            Value::String(program) => {
                let program = normalize_led_text(program);
                validate_led_text(&program).map_err(|error| StatusError::new(error.to_string()))?;
                let duration = command["duration_seconds"]
                    .as_f64()
                    .filter(|seconds| *seconds > 0.0 && *seconds <= 3600.0);
                let Some(duration) = duration else {
                    return refuse("Invalid animation duration");
                };
                Some((program, Duration::from_secs_f64(duration)))
            }
            _ => return refuse("Invalid animation program"),
        };
        self.play(is_closed, given, now);
        Ok(json!({"ok": true}))
    }

    fn write_led(&self, command: &Value, now: Now) -> StatusResult<Value> {
        let hold = seconds(command, "hold_seconds", 1.5)?;
        let (Some(program), Some(target)) = (
            command["program"].as_str(),
            command["target"]
                .as_str()
                .filter(|target| !target.is_empty()),
        ) else {
            return refuse("Invalid LED write command");
        };
        if program.trim() != "off" && self.settings().dark_hours.is_active(now.local) {
            return refuse("Device previews are paused during Dark Hours");
        }
        let mut writer = self.writer();
        if self.stop.is_requested() {
            return refuse(STOPPING);
        }
        let known = self
            .devices()
            .into_iter()
            .find(|device| device.target == target || device.root == target);
        let Some(device) = known else {
            return refuse("No SidePulse device has this target");
        };
        let written = writer
            .write(program, &device.target)
            .map_err(StatusError::new)?;
        let mut state = self.state();
        state.manual_pause_until = now.monotonic + hold;
        state.programs.remove(&written);
        let ids: Vec<_> = state
            .devices
            .iter()
            .filter(|device| device.target == written)
            .map(|device| device.id().to_owned())
            .collect();
        for id in ids {
            state.errors.remove(&id);
        }
        Ok(json!({"ok": true, "target": written}))
    }
}

impl OutputState {
    fn is_live(&mut self, is_dark: bool, scene: &Scene, now: Duration) -> bool {
        let Self {
            devices, errors, ..
        } = self;
        errors.retain(|id, _| devices.iter().any(|device| device.id() == id));
        if !self.is_enabled || now < self.ui_pause_until {
            return false;
        }
        if is_dark {
            self.manual_pause_until = Duration::ZERO;
            self.animation_until = Duration::ZERO;
            self.is_lid_frame_held = false;
        } else if now < self.manual_pause_until.max(self.animation_until) {
            return false;
        } else if self.is_lid_frame_held {
            if scene.may_hold_lid_frame {
                return false;
            }
            self.is_lid_frame_held = false;
        }
        true
    }

    fn planned(
        &mut self,
        settings: &Settings,
        scene: &Scene,
        is_dark: bool,
        now: Duration,
    ) -> Vec<Write> {
        let is_lights_out = is_dark && !settings.dark_hours.allows_alert(scene.mode);
        let is_preview = now < self.battery_preview_until;
        let mut writes = Vec::new();
        let mut live_targets = Vec::new();
        for device in &self.devices {
            let display = settings.display_of(device.id());
            if display == LedDisplay::Custom {
                continue;
            }
            let brightness = settings.brightness_of(device.id());
            let shows_battery = !is_dark && (display == LedDisplay::Battery || is_preview);
            let program = if is_lights_out {
                Ok("off".to_owned())
            } else if let Some(battery) = scene.battery.filter(|_| shows_battery) {
                Ok(battery_program(battery, device.leds(), brightness))
            } else {
                let (style, custom) = settings.animation(scene.mode.key());
                program_for_style(scene.mode, device.leds(), brightness, style, custom)
                    .map_err(|error| error.to_string())
            };
            if program.is_ok() {
                live_targets.push(device.target.clone());
            }
            if program.as_ref().ok() != self.programs.get(&device.target) || program.is_err() {
                writes.push(Write {
                    device_id: device.id().to_owned(),
                    target: device.target.clone(),
                    program,
                });
            }
        }
        self.programs
            .retain(|target, _| live_targets.contains(target));
        writes
    }
}
