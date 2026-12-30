use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sidepulse_core::{
    AgentMode, AwakeActivity, AwakePolicy, BatteryPower, MacSleepSnapshot, MonitorSnapshot,
    battery_safeguard_active, python_round,
};
use sidepulse_device::battery_diagnostics::BatterySnapshot;

use crate::awake::{AwakeAssertion, ClosedLidAwake, KeepAwake, Marker, Owner, SleepSetting};
use crate::history::Observed;
use crate::outputs::{Device, Now, Outputs, Scene};
use crate::settings::{DeviceSetting, Settings};

const LID_INTERVAL: Duration = Duration::from_secs(1);
const SLEEP_INTERVAL: Duration = Duration::from_secs(60);
const HISTORY_INTERVAL: Duration = Duration::from_secs(15);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(60);
const ERROR_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SleepReading {
    pub state: MacSleepSnapshot,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Temperatures {
    pub cpu: Option<f64>,
    pub case: Option<f64>,
}

pub trait Sensors: Send {
    fn battery(&mut self, full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String>;
    fn is_lid_closed(&mut self) -> Result<Option<bool>, String>;
    fn is_external_display_active(&mut self) -> Option<bool>;
    fn sleep(&mut self) -> SleepReading;
    fn temperatures(&mut self) -> Temperatures;
}

pub trait DeviceFinder: Send {
    fn changed_devices(&mut self) -> Option<Result<Vec<Device>, String>>;
    fn keep_alive(&mut self, device: &Device) -> Result<(), String>;
}

pub trait Journal: Send {
    fn record(&mut self, row: &Value) -> Result<(), String>;
    fn log(&mut self, line: &str);
}

pub struct Mac {
    pub sensors: Box<dyn Sensors>,
    pub finder: Box<dyn DeviceFinder>,
    pub journal: Box<dyn Journal>,
    pub assertion: Box<dyn AwakeAssertion>,
    pub sleep: Box<dyn SleepSetting>,
    pub marker: Box<dyn Marker>,
}

#[derive(Debug, Clone, Copy)]
struct Activity {
    mode: AgentMode,
    awake_mode: AgentMode,
    is_any_active: bool,
}

impl Activity {
    fn of(snapshot: &MonitorSnapshot) -> Self {
        let mode = snapshot.aggregate.mode;
        let is_working = snapshot.statuses.iter().any(|status| {
            matches!(
                status.mode,
                AgentMode::Working | AgentMode::ToolRunning | AgentMode::LongTaskProgress
            )
        });
        Self {
            mode,
            awake_mode: if is_working { AgentMode::Working } else { mode },
            is_any_active: snapshot.aggregate.active_count > 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartGrace {
    FiveMinutes,
    LikePython,
}

impl StartGrace {
    fn time(self) -> Duration {
        match self {
            Self::FiveMinutes => Duration::from_secs(300),
            Self::LikePython => Duration::ZERO,
        }
    }
}

pub struct Runtime {
    outputs: Arc<Outputs>,
    sensors: Box<dyn Sensors>,
    finder: Box<dyn DeviceFinder>,
    journal: Box<dyn Journal>,
    keep_awake: KeepAwake,
    closed_lid: ClosedLidAwake,
    grace: AwakeActivity,
    start_grace: StartGrace,
    awake_until: Option<Duration>,
    is_closed: bool,
    is_agent_awake: bool,
    is_battery_low: bool,
    is_plugged: Option<bool>,
    is_lid_closed: Option<bool>,
    is_display_sleep_requested: bool,
    battery: Option<BatterySnapshot>,
    battery_error: Option<String>,
    lid_error: Option<String>,
    sleep: Option<SleepReading>,
    history_error: Option<String>,
    keep_awake_error: Option<String>,
    closed_lid_error: Option<String>,
    next_lid: Duration,
    next_sleep: Duration,
    next_history: Duration,
    next_keepalive: Duration,
}

fn owner_name(owner: Owner) -> Option<&'static str> {
    match owner {
        Owner::Us => Some("sidepulse"),
        Owner::Other => Some("other"),
        Owner::Nobody | Owner::Unsettled => None,
    }
}

fn percent_text(percent: f64) -> String {
    if percent.fract() == 0.0 {
        format!("{percent:.0}%")
    } else {
        format!("{percent:.1}%")
    }
}

fn safeguard_reason(battery: Option<&BatterySnapshot>, threshold: f64) -> String {
    if threshold <= 0.0 {
        return "disabled".into();
    }
    let threshold = percent_text(threshold);
    let state = match battery {
        None => "battery unknown".into(),
        Some(battery) if !battery.battery_present => "no battery".into(),
        Some(battery) if battery.is_plugged => format!("battery {}%, plugged in", battery.percent),
        Some(battery) => format!("battery {}%", battery.percent),
    };
    format!("{state}, threshold {threshold}")
}

fn log_new_error(
    journal: &mut dyn Journal,
    name: &str,
    known: &mut Option<String>,
    error: Option<&String>,
) {
    if known.as_ref() != error {
        *known = error.cloned();
        if let Some(error) = error {
            journal.log(&format!("{name} error: {error}"));
        }
    }
}

fn migrated(settings: &Settings, found: &[Device]) -> Option<Vec<DeviceSetting>> {
    let mut devices = settings.devices.clone();
    for device in found {
        let Some(id) = device
            .device_id
            .as_ref()
            .filter(|id| !id.is_empty() && device.serial != "unassigned")
        else {
            continue;
        };
        let usb_id = format!("sidepulse-usb:{}", device.serial);
        let is_alias = |known: &DeviceSetting| known.id == device.root || known.id == usb_id;
        let is_known = devices.iter().any(|known| known.id == *id);
        if let Some(previous) = devices.iter().find(|known| is_alias(known)).cloned() {
            devices.retain(|known| !is_alias(known));
            if !is_known {
                devices.push(DeviceSetting {
                    id: id.clone(),
                    path: device.root.clone(),
                    ..previous
                });
            }
        }
    }
    (devices != settings.devices).then_some(devices)
}

impl Runtime {
    pub fn new(outputs: Arc<Outputs>, mac: Mac, start_grace: StartGrace) -> Self {
        Self {
            outputs,
            sensors: mac.sensors,
            finder: mac.finder,
            journal: mac.journal,
            keep_awake: KeepAwake::new(mac.assertion),
            closed_lid: ClosedLidAwake::new(mac.sleep, mac.marker),
            grace: AwakeActivity::default(),
            start_grace,
            awake_until: None,
            is_closed: false,
            is_agent_awake: false,
            is_battery_low: false,
            is_plugged: None,
            is_lid_closed: None,
            is_display_sleep_requested: false,
            battery: None,
            battery_error: None,
            lid_error: None,
            sleep: None,
            history_error: None,
            keep_awake_error: None,
            closed_lid_error: None,
            next_lid: Duration::ZERO,
            next_sleep: Duration::ZERO,
            next_history: Duration::ZERO,
            next_keepalive: Duration::ZERO,
        }
    }

    pub fn tick(&mut self, snapshot: &MonitorSnapshot, now: Now) {
        let activity = Activity::of(snapshot);
        let settings = self.outputs.settings();
        self.read_battery(&settings, now);
        self.keep_awake
            .set_enabled(self.outputs.is_keep_awake_enabled());
        self.sync_awake(&settings, activity, now);
        self.find_devices(&self.outputs.settings(), now);
        self.read_lid(&settings, activity, now);
        self.read_sleep(now);
        self.record_history(&settings, activity, now);
        let scene = Scene {
            mode: activity.mode,
            battery: self.battery.as_ref(),
            may_hold_lid_frame: self.may_hold_lid_frame(&settings, activity),
        };
        self.outputs.sync(&scene, now);
    }

    fn read_battery(&mut self, settings: &Settings, now: Now) {
        match self.sensors.battery(settings.full_charge_watts) {
            Ok(battery) => {
                self.battery_error = None;
                let is_plugged = battery.is_plugged;
                let is_changed = self.is_plugged.is_some_and(|known| known != is_plugged);
                if is_changed && settings.shows_power_change {
                    let until = now.monotonic.as_secs_f64() + settings.power_change_seconds;
                    self.outputs.preview_battery_until(
                        Duration::try_from_secs_f64(until).unwrap_or_default(),
                    );
                    let power = if is_plugged { "plugged" } else { "unplugged" };
                    self.journal.log(&format!("battery preview power={power}"));
                }
                self.is_plugged = Some(is_plugged);
                self.battery = Some(battery);
            }
            Err(error) => {
                self.battery_error = Some(error);
                self.battery = None;
            }
        }
    }

    fn find_devices(&mut self, settings: &Settings, now: Now) {
        match self.finder.changed_devices() {
            Some(Ok(devices)) => {
                self.outputs.set_devices(devices);
                self.next_keepalive = now.monotonic + KEEPALIVE_INTERVAL;
            }
            Some(Err(error)) => {
                self.outputs.set_devices(Vec::new());
                self.journal
                    .log(&format!("device discovery failed: {error}"));
            }
            None => {}
        }
        let devices = self.outputs.devices();
        if now.monotonic >= self.next_keepalive {
            self.next_keepalive = now.monotonic + KEEPALIVE_INTERVAL;
            let is_drive =
                |device: &&Device| device.model == "SidePulse Pro" && device.connection == "drive";
            for device in devices.iter().filter(is_drive) {
                if self.outputs.stop().is_requested() {
                    return;
                }
                if let Err(error) = self.finder.keep_alive(device) {
                    let root = &device.root;
                    self.journal
                        .log(&format!("Pro keepalive failed for {root}: {error}"));
                }
            }
        }
        if let Some(migrated) = migrated(settings, &devices)
            && self.outputs.save_devices(&migrated).is_err()
        {
            self.journal.log("device preferences could not be migrated");
        }
    }

    fn sync_awake(&mut self, settings: &Settings, activity: Activity, now: Now) {
        let now_ms = u64::try_from(now.monotonic.as_millis()).unwrap_or(u64::MAX);
        let awake_until = *self
            .awake_until
            .get_or_insert(now.monotonic + self.start_grace.time());
        self.is_agent_awake =
            self.grace.requested(activity.awake_mode, now_ms) || now.monotonic < awake_until;
        let power = self.battery.as_ref().map(|battery| BatteryPower {
            percent: f64::from(battery.percent),
            present: battery.battery_present,
            plugged_in: battery.is_plugged,
        });
        let threshold = settings.min_battery_percent;
        let is_battery_low = battery_safeguard_active(power, threshold);
        if is_battery_low != self.is_battery_low {
            let state = if is_battery_low { "active" } else { "released" };
            let reason = safeguard_reason(self.battery.as_ref(), threshold);
            self.journal
                .log(&format!("sleep_battery_safeguard={state} {reason}"));
        }
        self.is_battery_low = is_battery_low;
        let is_requested =
            settings.sleep_policy.should_hold(self.is_agent_awake) && !is_battery_low;
        let was_held = self.keep_awake.is_held();
        self.keep_awake.request(is_requested);
        let is_held = self.keep_awake.is_held();
        if was_held != is_held {
            let state = if is_held { "active" } else { "released" };
            self.journal.log(&format!("keep_awake={state}"));
        }
        log_new_error(
            &mut *self.journal,
            "keep_awake",
            &mut self.keep_awake_error,
            self.keep_awake.last_error.as_ref(),
        );
        self.sync_closed_lid(settings, now);
    }

    fn sync_closed_lid(&mut self, settings: &Settings, now: Now) {
        let was_disabled = self.closed_lid.is_sleep_disabled();
        let has_external_display = self.sensors.is_external_display_active();
        let is_plugged = self
            .battery
            .as_ref()
            .is_some_and(|battery| battery.is_plugged);
        let is_clamshell = has_external_display == Some(true) && is_plugged;
        let is_allowed = self.closed_lid.is_helper_installed() && !is_clamshell;
        self.closed_lid.set_allowed(is_allowed, now.monotonic);
        let policy = if self.is_battery_low || is_clamshell {
            AwakePolicy::Never
        } else {
            settings.sleep_policy
        };
        self.closed_lid
            .update(policy, self.is_agent_awake, now.monotonic);
        for note in self.closed_lid.take_notes() {
            self.journal.log(&note);
        }
        let is_disabled = self.closed_lid.is_sleep_disabled();
        if was_disabled != is_disabled {
            let state = if is_disabled { "active" } else { "released" };
            let policy = json!(settings.sleep_policy);
            let policy = policy.as_str().unwrap_or_default();
            self.journal
                .log(&format!("closed_lid_awake={state} policy={policy}"));
        }
        log_new_error(
            &mut *self.journal,
            "closed_lid_awake",
            &mut self.closed_lid_error,
            self.closed_lid.last_error.as_ref(),
        );
        let may_sleep_display = self.is_lid_closed == Some(true)
            && has_external_display == Some(false)
            && self.closed_lid.is_sleep_disabled();
        if !may_sleep_display {
            self.is_display_sleep_requested = false;
        } else if !self.is_display_sleep_requested {
            let result = self.closed_lid.sleep_display();
            self.is_display_sleep_requested = result.is_ok();
            self.journal.log(&match result {
                Ok(()) => "lid_display_sleep=requested".into(),
                Err(error) => format!("lid_display_sleep error: {error}"),
            });
        }
    }

    fn may_hold_lid_frame(&self, settings: &Settings, activity: Activity) -> bool {
        let is_awake =
            settings.sleep_policy.should_hold(activity.is_any_active) && !self.is_battery_low;
        self.is_lid_closed == Some(true) && !is_awake
    }

    fn read_lid(&mut self, settings: &Settings, activity: Activity, now: Now) {
        if now.monotonic < self.next_lid {
            return;
        }
        self.next_lid = now.monotonic + LID_INTERVAL;
        match self.sensors.is_lid_closed() {
            Ok(is_closed) => {
                if let Some(is_closed) = is_closed {
                    self.accept_lid(is_closed, settings, activity, now);
                }
                self.lid_error = None;
            }
            Err(error) => {
                self.lid_error = Some(error);
                self.next_lid = now.monotonic + ERROR_BACKOFF;
            }
        }
    }

    fn accept_lid(&mut self, is_closed: bool, settings: &Settings, activity: Activity, now: Now) {
        let previous = self.is_lid_closed.replace(is_closed);
        self.sync_closed_lid(settings, now);
        if previous.is_none_or(|previous| previous == is_closed) {
            return;
        }
        let runs_close_animation = match settings.sleep_policy {
            AwakePolicy::Never => true,
            AwakePolicy::Agents => !activity.is_any_active,
            AwakePolicy::Always => false,
        };
        if is_closed && !runs_close_animation {
            self.outputs.hold_lid_frame(false);
            return;
        }
        self.outputs
            .hold_lid_frame(is_closed && self.may_hold_lid_frame(settings, activity));
        self.outputs.play_lid_animation(is_closed, now);
    }

    fn read_sleep(&mut self, now: Now) {
        if now.monotonic < self.next_sleep {
            return;
        }
        let reading = self.sensors.sleep();
        self.next_sleep = now.monotonic
            + if reading.error.is_some() {
                ERROR_BACKOFF
            } else {
                SLEEP_INTERVAL
            };
        self.sleep = Some(reading);
    }

    fn record_history(&mut self, settings: &Settings, activity: Activity, now: Now) {
        if now.monotonic < self.next_history {
            return;
        }
        self.next_history = now.monotonic + HISTORY_INTERVAL;
        let at = i64::try_from(now.unix_ms)
            .ok()
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .unwrap_or_default();
        let row = Observed {
            at,
            mode: activity.mode,
            battery: self.battery.as_ref(),
            sleep: self.sleep.as_ref(),
            temperatures: self.sensors.temperatures(),
            is_lid_closed: self.is_lid_closed,
            is_awake_requested: self.keep_awake.is_requested,
            is_awake_held: self.keep_awake.is_held(),
            policy: settings.sleep_policy,
            is_battery_low: self.is_battery_low,
            min_battery_percent: settings.min_battery_percent,
            is_closed_lid_requested: self.closed_lid.is_requested,
            is_closed_lid_active: self.closed_lid.is_sleep_disabled(),
            closed_lid_owner: owner_name(self.closed_lid.owner()),
        }
        .to_json();
        let error = self.journal.record(&row).err();
        log_new_error(
            &mut *self.journal,
            "status_history",
            &mut self.history_error,
            error.as_ref(),
        );
    }

    pub fn view(&mut self) -> Value {
        json!({
            "battery": self.battery,
            "battery_error": self.battery_error,
            "battery_preview_until":
                python_round(self.outputs.battery_preview_until().as_secs_f64(), 6),
            "lid_closed": self.is_lid_closed,
            "lid_error": self.lid_error,
            "sleep_error": self.sleep.as_ref().and_then(|reading| reading.error.as_ref()),
            "history_error": self.history_error,
            "keep_awake_enabled": self.keep_awake.is_enabled(),
            "keep_awake_active": self.keep_awake.is_held(),
            "closed_lid_awake_active": self.closed_lid.is_sleep_disabled(),
            "closed_lid_awake_owner": owner_name(self.closed_lid.owner()),
            "battery_safeguard_active": self.is_battery_low,
            "app_update": {},
        })
    }

    pub fn close(&mut self) {
        if std::mem::replace(&mut self.is_closed, true) {
            return;
        }
        if let Err(error) = self.closed_lid.close() {
            self.journal.log(&format!(
                "disablesleep stays on until the next start: {error}"
            ));
        }
        self.keep_awake.release();
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.close();
    }
}
