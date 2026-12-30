use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};
use sidepulse_core::{
    ANIMATION_STATES, AgentMode, AwakePolicy, CustomAnimation, casefolded, default_animation,
};
use sidepulse_device::animations::BUILTIN_ANIMATIONS;

const WORKING_STATES: [&str; 3] = ["working", "tool_running", "long_task_progress"];
const LID_CLOSED_PROGRAM: &str = "0:#000000 75ms ease; 7:#000000 75ms ease\n\
    1:#000000 75ms ease; 6:#000000 75ms ease\n\
    2:#000000 75ms ease; 5:#000000 75ms ease\n\
    3:#000000 75ms ease; 4:#000000 75ms ease\n\
    #000000 1s";
const LID_OPEN_PROGRAM: &str = "off 90ms cosine\n\
    3:#00E5FF 180ms ease; 4:#00E5FF 180ms ease; 2:#00E5FF 180ms ease 80ms; 5:#00E5FF 180ms ease 80ms\n\
    1:#00FFB0 180ms ease; 6:#00FFB0 180ms ease; 0:#00FF66 180ms ease 80ms; 7:#00FF66 180ms ease 80ms\n\
    #00FF66 220ms ease\n\
    off 320ms ease-out";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedDisplay {
    Agent,
    Battery,
    Custom,
}

impl LedDisplay {
    fn from_key(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "agent" => Self::Agent,
            "battery" => Self::Battery,
            "custom" => Self::Custom,
            _ => return None,
        })
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Battery => "battery",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSetting {
    pub id: String,
    pub name: String,
    pub path: String,
    pub display: LedDisplay,
    pub brightness: u8,
}

impl DeviceSetting {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "path": self.path,
            "led_display": self.display.key(),
            "brightness": self.brightness,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub weekday: u8,
    pub minute: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DarkHours {
    is_enabled: bool,
    start_minute: u16,
    end_minute: u16,
    weekdays: Vec<u8>,
    allows_waiting: bool,
    allows_error: bool,
}

impl DarkHours {
    fn parse(value: &Value) -> Self {
        let minute = |key: &str, default: u16| {
            value[key]
                .as_u64()
                .and_then(|minute| u16::try_from(minute).ok())
                .filter(|minute| *minute < 1440)
                .unwrap_or(default)
        };
        let weekdays = value["weekdays"].as_array().map(|days| {
            (0..7)
                .filter(|day| {
                    days.iter()
                        .any(|named| named.as_u64() == Some(u64::from(*day)))
                })
                .collect()
        });
        Self {
            is_enabled: flag(&value["enabled"], false),
            start_minute: minute("start_minute", 0),
            end_minute: minute("end_minute", 390),
            weekdays: weekdays.unwrap_or_else(|| (0..7).collect()),
            allows_waiting: flag(&value["allow_waiting"], false),
            allows_error: flag(&value["allow_error"], false),
        }
    }

    pub fn is_active(&self, now: LocalTime) -> bool {
        if !self.is_enabled {
            return false;
        }
        let is_day = |day: u8| self.weekdays.contains(&day);
        if self.start_minute < self.end_minute {
            return is_day(now.weekday)
                && (self.start_minute..self.end_minute).contains(&now.minute);
        }
        if now.minute >= self.start_minute {
            return is_day(now.weekday);
        }
        now.minute < self.end_minute && is_day((now.weekday + 6) % 7)
    }

    pub fn allows_alert(&self, mode: AgentMode) -> bool {
        (self.allows_waiting && mode == AgentMode::WaitingForInput)
            || (self.allows_error && mode == AgentMode::BlockedError)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LidAnimation {
    pub program: String,
    pub duration_seconds: f64,
}

impl LidAnimation {
    fn parse(value: &Value, default: Self) -> Self {
        if !value.is_object() {
            return default;
        }
        let program = value["program"]
            .as_str()
            .filter(|program| !program.trim().is_empty());
        let duration = number(&value["duration_seconds"]).unwrap_or(default.duration_seconds);
        Self {
            program: program.map_or(default.program, str::to_owned),
            duration_seconds: duration.clamp(0.1, 10.0),
        }
    }

    fn to_json(&self) -> Value {
        json!({"program": self.program, "duration_seconds": self.duration_seconds})
    }
}

pub fn default_lid_animation(is_closed: bool) -> LidAnimation {
    if is_closed {
        LidAnimation {
            program: LID_CLOSED_PROGRAM.into(),
            duration_seconds: 1.3,
        }
    } else {
        LidAnimation {
            program: LID_OPEN_PROGRAM.into(),
            duration_seconds: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NamedProgram {
    animation: CustomAnimation,
    file: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub led_display: LedDisplay,
    pub devices: Vec<DeviceSetting>,
    pub sleep_policy: AwakePolicy,
    pub min_battery_percent: f64,
    pub full_charge_watts: Option<f64>,
    pub shows_power_change: bool,
    pub power_change_seconds: f64,
    pub dark_hours: DarkHours,
    pub session_timeout_seconds: f64,
    lid_closed: LidAnimation,
    lid_open: LidAnimation,
    animations: BTreeMap<String, String>,
    custom: BTreeMap<String, NamedProgram>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::parse(&json!({}), Path::new("/nonexistent"))
    }
}

fn flag(value: &Value, default: bool) -> bool {
    value.as_bool().unwrap_or(default)
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        value => value.as_f64(),
    }
}

fn brightness(value: &Value) -> u8 {
    number(value).map_or(255, |value| value.round_ties_even().clamp(0.0, 255.0) as u8)
}

fn sleep_policy(value: &Value) -> Option<AwakePolicy> {
    Some(match value.as_str()? {
        "never" => AwakePolicy::Never,
        "agents" => AwakePolicy::Agents,
        "always" => AwakePolicy::Always,
        _ => return None,
    })
}

fn sleep_policy_of(document: &Value) -> AwakePolicy {
    sleep_policy(&document["sleep_prevention_policy"]).unwrap_or_else(|| {
        let legacy = [
            sleep_policy(&document["open_lid_awake_policy"]),
            sleep_policy(&document["closed_lid_awake_policy"]),
        ];
        [AwakePolicy::Always, AwakePolicy::Agents, AwakePolicy::Never]
            .into_iter()
            .find(|policy| legacy.contains(&Some(*policy)))
            .unwrap_or(AwakePolicy::Agents)
    })
}

fn is_builtin(id: &str) -> bool {
    BUILTIN_ANIMATIONS.iter().any(|(known, _)| *known == id)
}

fn slug(text: &str, allowed: &[u8]) -> String {
    let mut slug = String::new();
    for ch in casefolded(text).chars() {
        let is_kept = u8::try_from(ch).is_ok_and(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || allowed.contains(&byte)
        });
        if is_kept {
            slug.push(ch);
        } else if !slug.ends_with('\0') {
            slug.push('\0');
        }
    }
    slug.replace('\0', "-").trim_matches('-').to_owned()
}

fn animation_file(id: &str) -> String {
    let stem = slug(id.strip_prefix("custom:").unwrap_or(id), b"_-");
    let stem = if stem.is_empty() { "animation" } else { &stem };
    format!("{stem}.LED")
}

fn is_animation_file(name: &str) -> bool {
    let path = Path::new(name);
    path.file_name().is_some_and(|file| file == name)
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("led"))
}

fn normalized_program(program: &str) -> String {
    program
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

fn custom_animations(value: &Value, folder: &Path) -> BTreeMap<String, NamedProgram> {
    let mut animations = BTreeMap::new();
    for (id, raw) in value.as_object().into_iter().flatten() {
        if !id.starts_with("custom:") || !raw.is_object() {
            continue;
        }
        let file = raw["file"]
            .as_str()
            .filter(|file| is_animation_file(file))
            .map_or_else(|| animation_file(id), str::to_owned);
        let program = fs::read_to_string(folder.join(&file))
            .ok()
            .or_else(|| raw["program"].as_str().map(str::to_owned));
        let name = raw["name"].as_str().map(str::trim);
        if let (Some(name), Some(program)) = (name.filter(|name| !name.is_empty()), program) {
            let animation = CustomAnimation {
                name: name.to_owned(),
                program: normalized_program(&program),
            };
            animations.insert(id.clone(), NamedProgram { animation, file });
        }
    }
    animations
}

fn titled(state: &str) -> String {
    state
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(1.min(word.len()));
            first.to_uppercase() + rest
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn unused_custom_id(name: &str, used: &BTreeMap<String, NamedProgram>) -> String {
    let base = format!("custom:{}", slug(name, b""));
    let mut id = base.clone();
    let mut suffix = 2;
    while used.contains_key(&id) {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

fn selected_animations(
    value: &Value,
    custom: &mut BTreeMap<String, NamedProgram>,
) -> BTreeMap<String, String> {
    let mut selected = BTreeMap::new();
    for state in ANIMATION_STATES {
        let raw = &value[state];
        if !raw.is_object() {
            continue;
        }
        let mut id = raw["style"].as_str().unwrap_or_default().to_owned();
        if id == "custom"
            && let Some(program) = raw["custom_program"]
                .as_str()
                .filter(|program| !program.trim().is_empty())
        {
            let name = format!("Custom {}", titled(state));
            id = unused_custom_id(&name, custom);
            let animation = CustomAnimation {
                name,
                program: program.to_owned(),
            };
            let file = animation_file(&id);
            custom.insert(id.clone(), NamedProgram { animation, file });
        }
        if !is_builtin(&id) && !custom.contains_key(&id) {
            id = default_animation(state).to_owned();
        }
        selected.insert(state.to_owned(), id);
    }
    let working = WORKING_STATES
        .iter()
        .find_map(|state| selected.get(*state).cloned());
    if let Some(working) = working {
        for state in WORKING_STATES {
            selected.insert(state.to_owned(), working.clone());
        }
    }
    selected
}

fn device_settings(value: &Value, default: LedDisplay) -> Vec<DeviceSetting> {
    let mut devices: Vec<DeviceSetting> = Vec::new();
    let named = |value: &Value| {
        value
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    for item in value.as_array().into_iter().flatten() {
        let Some(id) = named(&item["id"]) else {
            continue;
        };
        if devices.iter().any(|known| known.id == id) {
            continue;
        }
        let path = named(&item["path"]).unwrap_or_else(|| id.clone());
        let name = named(&item["name"]).unwrap_or_else(|| {
            Path::new(&path)
                .file_name()
                .map_or_else(|| id.clone(), |name| name.to_string_lossy().into_owned())
        });
        devices.push(DeviceSetting {
            id,
            name,
            path,
            display: LedDisplay::from_key(&item["led_display"]).unwrap_or(default),
            brightness: brightness(&item["brightness"]),
        });
    }
    devices
}

fn session_timeout(document: &Value) -> f64 {
    let mut timeout = 3600.0;
    for key in [
        "recent_session_retention_seconds",
        "idle_timeout_seconds",
        "session_timeout_seconds",
    ] {
        let value = document["agent_list"].get(key).unwrap_or(&document[key]);
        timeout = number(value).map_or(timeout, |seconds| seconds.max(0.0));
    }
    timeout
}

impl Settings {
    pub fn parse(document: &Value, animation_dir: &Path) -> Self {
        let led_display =
            LedDisplay::from_key(&document["led_display"]).unwrap_or(LedDisplay::Agent);
        let battery = &document["battery_monitoring"];
        let min_battery = document["sleep_prevention"]
            .get("min_battery_percent")
            .unwrap_or(&document["sleep_prevention_min_battery_percent"]);
        let mut custom = custom_animations(&document["custom_agent_animations"], animation_dir);
        let animations = selected_animations(&document["agent_animations"], &mut custom);
        Self {
            led_display,
            devices: device_settings(&document["devices"], led_display),
            sleep_policy: sleep_policy_of(document),
            min_battery_percent: number(min_battery)
                .map_or(20.0, |percent| percent.clamp(0.0, 100.0)),
            full_charge_watts: number(&battery["full_charge_watts"]).filter(|watts| *watts > 0.0),
            shows_power_change: flag(&battery["show_on_power_change"], true),
            power_change_seconds: number(&battery["power_change_preview_seconds"]).unwrap_or(7.0),
            dark_hours: DarkHours::parse(&document["dark_hours"]),
            session_timeout_seconds: session_timeout(document),
            lid_closed: LidAnimation::parse(
                &document["lid_closed_animation"],
                default_lid_animation(true),
            ),
            lid_open: LidAnimation::parse(
                &document["lid_open_animation"],
                default_lid_animation(false),
            ),
            animations,
            custom,
        }
    }

    pub fn display_of(&self, device_id: &str) -> LedDisplay {
        self.device(device_id)
            .map_or(self.led_display, |device| device.display)
    }

    pub fn brightness_of(&self, device_id: &str) -> u8 {
        self.device(device_id)
            .map_or(255, |device| device.brightness)
    }

    fn device(&self, id: &str) -> Option<&DeviceSetting> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn lid_animation(&self, is_closed: bool) -> &LidAnimation {
        if is_closed {
            &self.lid_closed
        } else {
            &self.lid_open
        }
    }

    pub fn animation_id(&self, state: &str) -> &str {
        self.animations
            .get(state)
            .map_or_else(|| default_animation(state), String::as_str)
    }

    pub fn animation(&self, state: &str) -> (&str, &str) {
        let id = self.animation_id(state);
        match self.custom.get(id) {
            Some(custom) => ("custom", &custom.animation.program),
            None => (id, ""),
        }
    }

    pub fn to_json(&self) -> Value {
        let animations: Map<String, Value> = self
            .animations
            .iter()
            .map(|(state, id)| (state.clone(), json!({"style": id, "custom_program": ""})))
            .collect();
        let custom: Map<String, Value> = self
            .custom
            .iter()
            .map(|(id, custom)| {
                let entry = json!({"name": custom.animation.name, "file": custom.file});
                (id.clone(), entry)
            })
            .collect();
        json!({
            "led_display": self.led_display.key(),
            "devices": self.devices.iter().map(DeviceSetting::to_json).collect::<Vec<_>>(),
            "sleep_prevention_policy": self.sleep_policy,
            "sleep_prevention": {"min_battery_percent": self.min_battery_percent},
            "battery_monitoring": {
                "full_charge_watts": self.full_charge_watts,
                "show_on_power_change": self.shows_power_change,
                "power_change_preview_seconds": self.power_change_seconds,
            },
            "dark_hours": {
                "enabled": self.dark_hours.is_enabled,
                "start_minute": self.dark_hours.start_minute,
                "end_minute": self.dark_hours.end_minute,
                "weekdays": self.dark_hours.weekdays,
                "allow_waiting": self.dark_hours.allows_waiting,
                "allow_error": self.dark_hours.allows_error,
            },
            "session_timeout_seconds": self.session_timeout_seconds,
            "lid_closed_animation": self.lid_closed.to_json(),
            "lid_open_animation": self.lid_open.to_json(),
            "agent_animations": animations,
            "custom_agent_animations": custom,
        })
    }
}
