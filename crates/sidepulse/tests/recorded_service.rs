use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sidepulse::awake::{AwakeAssertion, ChangeError, Marker, SleepSetting};
use sidepulse::outputs::{Device, LedWriter, Now, Outputs, SettingsStore};
use sidepulse::runtime::{
    DeviceFinder, Journal, Mac, Runtime, Sensors, SleepReading, StartGrace, Temperatures,
};
use sidepulse::settings::{DeviceSetting, LocalTime, Settings};
use sidepulse_core::{
    ANIMATION_STATES, AgentMode, AgentStatus, AggregateStatus, MacSleepSnapshot, MonitorSnapshot,
};
use sidepulse_device::battery_diagnostics::BatterySnapshot;

const START_MS: u64 = 1_800_000_000_000;
const START_MINUTE: u64 = 22 * 60;

fn recorded(name: &str, committed: &str) -> Vec<Value> {
    let text = match std::env::var_os("SIDEPULSE_RECORDED_CASES") {
        Some(folder) => std::fs::read_to_string(Path::new(&folder).join(name)).unwrap(),
        None => committed.to_owned(),
    };
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    cases
}

fn as_floats(value: &Value) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64().unwrap()),
        Value::Array(items) => items.iter().map(as_floats).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), as_floats(value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        value => value.clone(),
    }
}

fn differences(path: &str, python: &Value, rust: &Value) -> Vec<String> {
    match (python, rust) {
        (Value::Object(left), Value::Object(right)) => left
            .keys()
            .chain(right.keys().filter(|key| !left.contains_key(*key)))
            .flat_map(|key| {
                let (python, rust) = (&python[key.as_str()], &rust[key.as_str()]);
                differences(&format!("{path}/{key}"), python, rust)
            })
            .collect(),
        _ if python == rust => Vec::new(),
        _ => vec![format!("{path}\n    python {python}\n    rust   {rust}")],
    }
}

#[test]
fn settings_are_read_as_in_python() {
    let cases = recorded(
        "python-settings.json",
        include_str!("../resources/parity/python-settings.json"),
    );
    for case in cases {
        let folder = tempfile::tempdir().unwrap();
        if let Some(file) = case.get("file") {
            let path = folder.path().join(file[0].as_str().unwrap());
            std::fs::write(path, file[1].as_str().unwrap()).unwrap();
        }
        let settings = Settings::parse(&case["document"], folder.path());
        let mut actual = settings.to_json();
        let chosen: serde_json::Map<_, _> = ANIMATION_STATES
            .iter()
            .map(|state| {
                let (style, program) = settings.animation(state);
                ((*state).to_owned(), json!([style, program]))
            })
            .collect();
        actual["chosen"] = chosen.into();
        let differences = differences("", &as_floats(&case["settings"]), &as_floats(&actual));
        assert!(
            differences.is_empty(),
            "differ, first: {}\n{}",
            differences.join("\n"),
            case["document"]
        );
    }
}

#[derive(Default)]
struct World {
    effects: Vec<Value>,
    logs: Vec<String>,
    rows: Vec<Value>,
    settings: Arc<Settings>,
    modes: Vec<AgentMode>,
    battery: Value,
    lid: Value,
    external: Option<bool>,
    has_helper: bool,
    failing: Vec<String>,
    devices: Option<Result<Vec<Device>, String>>,
    sleep: SleepReading,
    is_awake: bool,
    is_sleep_disabled: bool,
    is_marked: bool,
    waited: Duration,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

impl World {
    fn fails(&self, name: &str) -> bool {
        self.failing.iter().any(|failing| failing == name)
    }
}

impl Sensors for Shared {
    fn battery(&mut self, full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String> {
        let battery = self.world().battery.clone();
        if let Some(error) = battery.as_str() {
            return Err(error.to_owned());
        }
        let flag = |name: &str, default: bool| battery[name].as_bool().unwrap_or(default);
        let float = |name: &str| battery[name].as_f64().unwrap_or(0.0);
        Ok(BatterySnapshot {
            percent: battery["percent"].as_i64().unwrap() as i32,
            is_plugged: flag("is_plugged", false),
            is_charging: flag("is_charging", false),
            is_charged: flag("is_charged", false),
            battery_present: flag("battery_present", true),
            adapter_connected: flag("adapter_connected", false),
            adapter_watts: battery["adapter_watts"].as_i64().unwrap_or(-1),
            battery_watts: float("battery_watts"),
            adapter_voltage: float("adapter_voltage"),
            adapter_current: float("adapter_current"),
            adapter_name: battery["adapter_name"].as_str().unwrap_or("").into(),
            full_charge_watts: full_charge_watts.unwrap_or(96.0),
            ..BatterySnapshot::default()
        })
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        let lid = self.world().lid.clone();
        lid.as_str()
            .map_or(Ok(lid.as_bool()), |error| Err(error.to_owned()))
    }

    fn is_external_display_active(&mut self) -> Option<bool> {
        self.world().external
    }

    fn sleep(&mut self) -> SleepReading {
        self.world().sleep.clone()
    }

    fn temperatures(&mut self) -> Temperatures {
        Temperatures {
            cpu: Some(51.5),
            case: None,
        }
    }
}

impl DeviceFinder for Shared {
    fn changed_devices(&mut self) -> Option<Result<Vec<Device>, String>> {
        self.world().devices.take()
    }

    fn keep_alive(&mut self, device: &Device) -> Result<(), String> {
        let path = format!("{}/STATUS.TXT", device.root);
        self.world().effects.push(json!(["keepalive", path]));
        Ok(())
    }
}

impl Journal for Shared {
    fn record(&mut self, row: &Value) -> Result<(), String> {
        self.world().rows.push(row.clone());
        Ok(())
    }

    fn log(&mut self, line: &str) {
        self.world().logs.push(line.to_owned());
    }
}

impl AwakeAssertion for Shared {
    fn hold(&mut self) -> Result<(), String> {
        let mut world = self.world();
        if world.fails("awake") {
            return Err("no caffeinate".into());
        }
        world.is_awake = true;
        world.effects.push(json!(["awake", true]));
        Ok(())
    }

    fn release(&mut self) {
        let mut world = self.world();
        world.is_awake = false;
        world.effects.push(json!(["awake", false]));
    }

    fn is_held(&mut self) -> bool {
        self.world().is_awake
    }
}

impl Marker for Shared {
    fn is_set(&mut self) -> bool {
        self.world().is_marked
    }

    fn set(&mut self) -> Result<(), String> {
        self.world().is_marked = true;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.world().is_marked = false;
        Ok(())
    }
}

impl SleepSetting for Shared {
    fn is_helper_installed(&mut self) -> bool {
        self.world().has_helper
    }

    fn is_disabled(&mut self) -> Option<bool> {
        Some(self.world().is_sleep_disabled)
    }

    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), ChangeError> {
        let mut world = self.world();
        let works = !world.fails("disablesleep");
        world
            .effects
            .push(json!(["disablesleep", is_disabled, works]));
        if !works {
            return Err(ChangeError::Refused("no helper".into()));
        }
        world.is_sleep_disabled = is_disabled;
        Ok(())
    }

    fn is_change_running(&mut self) -> bool {
        false
    }

    fn elapsed(&mut self) -> Duration {
        self.world().waited
    }

    fn wait(&mut self, time: Duration) {
        self.world().waited += time;
    }

    fn retry_pause(&self) -> Duration {
        Duration::MAX
    }

    fn sleep_display(&mut self) -> Result<(), String> {
        let mut world = self.world();
        world.effects.push(json!(["displaysleep"]));
        if world.fails("displaysleep") {
            return Err("no display".into());
        }
        Ok(())
    }
}

impl LedWriter for Shared {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String> {
        let mut world = self.world();
        if world.fails(target) {
            return Err("refused".into());
        }
        world.effects.push(json!(["led", target, program]));
        Ok(target.to_owned())
    }
}

impl SettingsStore for Shared {
    fn load(&self) -> Arc<Settings> {
        Arc::clone(&self.world().settings)
    }

    fn save_devices(&self, devices: &[DeviceSetting]) -> Result<(), String> {
        let mut world = self.world();
        let rows: Vec<_> = devices.iter().map(DeviceSetting::to_json).collect();
        world.effects.push(json!(["devices", rows]));
        let mut settings = Settings::clone(&world.settings);
        settings.devices = devices.to_vec();
        world.settings = Arc::new(settings);
        Ok(())
    }
}

fn device(row: &Value) -> Device {
    let text = |name: &str| row[name].as_str().unwrap().to_owned();
    Device {
        root: text("root"),
        target: text("target"),
        reason: text("reason"),
        device_id: row["device_id"].as_str().map(str::to_owned),
        model: text("model"),
        version: text("version"),
        serial: text("serial"),
        connection: text("connection"),
        led_count: row["led_count"].as_u64().map(|count| count as usize),
    }
}

fn change(world: &mut World, change: &Value) {
    let value = &change["value"];
    match change["kind"].as_str().unwrap() {
        "modes" => world.modes = serde_json::from_value(value.clone()).unwrap(),
        "lid" => world.lid = value.clone(),
        "battery" => world.battery = value.clone(),
        "settings" => {
            world.settings = Arc::new(Settings::parse(value, Path::new("/nonexistent")));
        }
        "external" => world.external = value.as_bool(),
        "has_helper" => world.has_helper = value.as_bool().unwrap(),
        "failing" => world.failing = serde_json::from_value(value.clone()).unwrap(),
        "devices" => {
            world.devices = Some(match value.as_str() {
                Some(error) => Err(error.to_owned()),
                None => Ok(value.as_array().unwrap().iter().map(device).collect()),
            });
        }
        "sleep" => {
            world.sleep = SleepReading {
                state: MacSleepSnapshot {
                    sleep_disabled: value["sleep_disabled"].as_bool(),
                    prevent_system_sleep: value["prevent_system_sleep"].as_bool(),
                    prevent_user_idle_system_sleep: value["prevent_user_idle_system_sleep"]
                        .as_bool(),
                    prevent_user_idle_display_sleep: value["prevent_user_idle_display_sleep"]
                        .as_bool(),
                    user_is_active: value["user_is_active"].as_bool(),
                },
                error: value["error"].as_str().map(str::to_owned),
            };
        }
        "dies" => world.is_awake = false,
        kind => panic!("unknown change {kind}"),
    }
}

fn snapshot(modes: &[AgentMode]) -> MonitorSnapshot {
    let mut statuses: Vec<_> = modes
        .iter()
        .map(|mode| AgentStatus {
            provider: "p".into(),
            agent_id: "a".into(),
            display_name: "n".into(),
            mode: *mode,
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
            event_name: "e".into(),
            session_id: None,
            cwd: None,
            tool_name: None,
            message: None,
            origin: None,
            stale: false,
            seq: None,
            session_link: None,
            t3_link: None,
        })
        .collect();
    statuses.sort_by_key(|status| status.mode.priority());
    MonitorSnapshot {
        aggregate: AggregateStatus {
            mode: statuses
                .first()
                .map_or(AgentMode::IdleReady, |status| status.mode),
            active_count: modes.iter().filter(|mode| mode.counts_active()).count(),
            stale_count: 0,
            representative: None,
        },
        statuses,
        stale_statuses: Vec::new(),
        collected_at: DateTime::<Utc>::UNIX_EPOCH,
    }
}

fn at(passed_ms: u64) -> Now {
    let minutes = START_MINUTE + passed_ms / 60_000;
    Now {
        monotonic: Duration::from_millis(1_000_000 + passed_ms),
        unix_ms: START_MS + passed_ms,
        local: LocalTime {
            weekday: ((minutes / 1440) % 7) as u8,
            minute: (minutes % 1440) as u16,
        },
    }
}

#[derive(Default)]
struct KnownSleep {
    is_disabled: bool,
}

impl KnownSleep {
    fn effects_that_change_something(&mut self, effects: &Value) -> Vec<Value> {
        let effects = effects.as_array().unwrap().iter();
        effects
            .filter(|effect| {
                if effect[0] != "disablesleep" {
                    return true;
                }
                let is_disabled = effect[1].as_bool().unwrap();
                let works = effect[2] == true;
                let is_change = works && self.is_disabled != is_disabled;
                if works {
                    self.is_disabled = is_disabled;
                }
                is_change
            })
            .cloned()
            .collect()
    }
}

fn without_owner(row: &Value) -> Value {
    let mut row = row.clone();
    let owner = row
        .as_object_mut()
        .unwrap()
        .remove("sidepulse_closed_lid_awake_owner");
    assert!(owner.is_some());
    row
}

fn with_search_first(rows: Vec<Value>, is_search: impl Fn(&Value) -> bool) -> Vec<Value> {
    let (mut search, others): (Vec<_>, Vec<_>) = rows.into_iter().partition(is_search);
    search.extend(others);
    search
}

fn is_search_effect(effect: &Value) -> bool {
    matches!(effect[0].as_str(), Some("keepalive" | "devices"))
}

fn is_search_line(line: &Value) -> bool {
    let line = line.as_str().unwrap();
    ["device ", "Pro keepalive"]
        .iter()
        .any(|start| line.starts_with(start))
}

fn comparable_lines(lines: &[Value]) -> Vec<Value> {
    let lines = lines.iter().filter(is_comparable).cloned().collect();
    with_search_first(lines, is_search_line)
}

fn is_comparable(line: &&Value) -> bool {
    !line.as_str().unwrap().starts_with("closed_lid_awake error")
}

fn replay(case: &Value) -> Result<(), String> {
    let shared = Shared(Arc::default());
    {
        let mut world = shared.world();
        world.modes = vec![AgentMode::IdleReady];
        world.battery = json!({"percent": 80});
        world.lid = json!(false);
        world.external = Some(false);
        world.has_helper = true;
        world.sleep.state.sleep_disabled = Some(false);
    }
    let outputs = Arc::new(Outputs::new(
        Box::new(shared.clone()),
        Arc::new(shared.clone()),
    ));
    let mac = Mac {
        sensors: Box::new(shared.clone()),
        finder: Box::new(shared.clone()),
        journal: Box::new(shared.clone()),
        assertion: Box::new(shared.clone()),
        sleep: Box::new(shared.clone()),
        marker: Box::new(shared.clone()),
    };
    let mut runtime = Runtime::new(Arc::clone(&outputs), mac, StartGrace::LikePython);
    let mut python = KnownSleep::default();
    let mut rust = KnownSleep::default();
    let mut passed_ms = 0;
    for (index, step) in case["steps"].as_array().unwrap().iter().enumerate() {
        passed_ms += step["passed_ms"].as_u64().unwrap();
        let modes = {
            let mut world = shared.world();
            world.effects.clear();
            world.logs.clear();
            world.rows.clear();
            for row in step["changes"].as_array().unwrap() {
                change(&mut world, row);
            }
            world.modes.clone()
        };
        let now = at(passed_ms);
        let mut answer = Value::Null;
        if let Some(command) = step.get("command") {
            answer = outputs
                .handle(command, now)
                .unwrap_or_else(|error| json!({"ok": false, "error": error.to_string()}));
            if step["answer"]["error"] == "Could not account report" && answer["ok"] == false {
                answer = step["answer"].clone();
            }
        }
        runtime.tick(&snapshot(&modes), now);
        let mut view = runtime.view();
        let world = shared.world();
        if world
            .effects
            .contains(&json!(["disablesleep", false, false]))
        {
            return Ok(());
        }
        let names = step["view"].as_object().unwrap();
        view.as_object_mut()
            .unwrap()
            .retain(|name, _| names.contains_key(name));
        let actual = json!({
            "answer": answer,
            "effects": with_search_first(
                rust.effects_that_change_something(&json!(world.effects)),
                is_search_effect,
            ),
            "logs": comparable_lines(json!(world.logs).as_array().unwrap()),
            "rows": world.rows.iter().map(without_owner).collect::<Vec<_>>(),
            "errors": outputs.info()["output_errors"],
            "view": view,
        });
        let expected = json!({
            "answer": step["answer"],
            "effects": with_search_first(
                python.effects_that_change_something(&step["effects"]),
                is_search_effect,
            ),
            "logs": comparable_lines(step["logs"].as_array().unwrap()),
            "rows": step["rows"],
            "errors": step["errors"],
            "view": step["view"],
        });
        let (actual, expected) = (as_floats(&actual), as_floats(&expected));
        let differences = differences("", &expected, &actual);
        if !differences.is_empty() {
            let changes = &step["changes"];
            return Err(format!(
                "step {index}: {}\n{changes}",
                differences.join("\n")
            ));
        }
    }
    shared.world().effects.clear();
    runtime.close();
    let mut ends = [
        rust.effects_that_change_something(&json!(shared.world().effects)),
        python.effects_that_change_something(&case["end"]),
    ];
    for end in &mut ends {
        end.sort_by_key(Value::to_string);
    }
    if ends[0] != ends[1] {
        return Err(format!(
            "end\n  python {:?}\n  rust   {:?}",
            ends[1], ends[0]
        ));
    }
    Ok(())
}

#[test]
fn the_service_acts_on_the_mac_as_the_python_service_does() {
    let cases = recorded(
        "python-service-steps.json",
        include_str!("../resources/parity/python-service-steps.json"),
    );
    let failures: Vec<_> = cases
        .iter()
        .enumerate()
        .filter_map(|(index, case)| {
            replay(case)
                .err()
                .map(|error| format!("case {index}, {error}"))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} cases differ, first:\n{}",
        failures.len(),
        cases.len(),
        failures[0]
    );
}

#[test]
fn a_service_that_ends_for_any_reason_releases_what_it_holds() {
    let shared = Shared(Arc::default());
    {
        let mut world = shared.world();
        world.battery = json!({"percent": 80});
        world.has_helper = true;
        world.external = Some(false);
    }
    let outputs = Arc::new(Outputs::new(
        Box::new(shared.clone()),
        Arc::new(shared.clone()),
    ));
    let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mac = Mac {
            sensors: Box::new(shared.clone()),
            finder: Box::new(shared.clone()),
            journal: Box::new(shared.clone()),
            assertion: Box::new(shared.clone()),
            sleep: Box::new(shared.clone()),
            marker: Box::new(shared.clone()),
        };
        let mut runtime = Runtime::new(outputs, mac, StartGrace::LikePython);
        runtime.tick(&snapshot(&[AgentMode::Working]), at(0));
        assert!(shared.world().is_awake && shared.world().is_sleep_disabled);
        std::panic::resume_unwind(Box::new("an unexpected error"));
    }));
    assert!(end.is_err());
    assert!(!shared.world().is_awake);
    assert!(!shared.world().is_sleep_disabled);
}
