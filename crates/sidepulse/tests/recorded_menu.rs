use std::fs;
use std::path::Path;

use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde_json::{Map, Value, json};
use sidepulse::menu::{
    Action, Entry, Item, MenuDevice, MenuInput, MenuSettings, MenuState, StateLog, log_line, menu,
    menu_devices, remembered_devices,
};
use sidepulse::settings::{DeviceSetting, LedDisplay, Settings};
use sidepulse_core::{AgentMode, MonitorSnapshot};

const HOME: &str = "{home}";

fn cases(name: &str, committed: &str) -> Vec<Value> {
    let recorded = std::env::var("SIDEPULSE_RECORDED_CASES")
        .map(|folder| fs::read_to_string(format!("{folder}/{name}")).unwrap());
    let cases: Vec<Value> = serde_json::from_str(recorded.as_deref().unwrap_or(committed)).unwrap();
    assert!(!cases.is_empty());
    cases
}

fn described(action: &Action) -> (&'static str, Value) {
    match action {
        Action::OpenSession(status) => ("open", json!(status.agent_id)),
        Action::SetDisplay(device, display) => (display.key(), json!(device.id)),
        Action::SetBrightness(device) => ("brightness", json!(device.id)),
        Action::RemoveDevice(id) => ("remove", json!(id)),
        Action::SetSleepPolicy(policy) => ("policy", json!(policy)),
        Action::StartService => ("service", Value::Null),
        Action::OpenSettings => ("settings", Value::Null),
        Action::Quit => ("quit", Value::Null),
    }
}

fn row(item: &Item) -> Value {
    let (action, object) = item.action.as_ref().map(described).unzip();
    json!({
        "title": item.title,
        "action": action,
        "object": object,
        "is_on": item.is_on,
        "tooltip": item.tooltip,
        "key": item.key,
        "children": rows(&item.children),
    })
}

fn rows(entries: &[Entry]) -> Vec<Value> {
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Separator => json!("separator"),
            Entry::Slider(MenuDevice { id, brightness, .. }) => {
                json!({"slider": id, "value": f64::from(*brightness)})
            }
            Entry::Item(item) => row(item),
        })
        .collect()
}

#[test]
fn the_menu_has_the_rows_of_python() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    for name in ["work/demo/.git", "work/demo/sub", "work/x-y z/.git"] {
        fs::create_dir_all(home.join(name)).unwrap();
    }
    let home = home.to_str().unwrap();
    let committed = include_str!("../resources/parity/python-menus.json");
    for case in cases("python-menus.json", committed) {
        let snapshot = case["snapshot"].to_string().replace(HOME, home);
        let snapshot: MonitorSnapshot = serde_json::from_str(&snapshot).unwrap();
        let settings = Settings::parse(&case["settings"], Path::new("/nonexistent"));
        let menu_settings = MenuSettings::parse(&case["settings"], &settings);
        let devices = menu_devices(case["devices"].as_array().unwrap(), &settings);
        let entries = menu(&MenuInput {
            snapshot: &snapshot,
            settings: &settings,
            menu_settings: &menu_settings,
            devices: &devices,
            errors: case["errors"].as_object().unwrap_or(&Map::new()),
        });
        let found = rows(&entries[1..]);
        let expected = case["rows"].as_array().unwrap();
        for (found, expected) in found.iter().zip(expected) {
            assert_eq!(found, expected, "{}", case["snapshot"]);
        }
        assert_eq!(found.len(), expected.len());
        let known = remembered_devices(&devices, &settings);
        let known = known.unwrap_or_else(|| settings.devices.clone());
        let known: Vec<Value> = known.iter().map(DeviceSetting::to_json).collect();
        assert_eq!(json!(known), case["remembered"]);
    }
}

#[test]
fn the_log_has_the_state_lines_of_python() {
    let committed = include_str!("../resources/parity/python-menu-states.json");
    let start = DateTime::parse_from_rfc3339("2027-01-04T13:00:05.25Z").unwrap();
    for case in cases("python-menu-states.json", committed) {
        let minutes = i32::try_from(case["offset"].as_i64().unwrap()).unwrap();
        let zone = FixedOffset::east_opt(minutes * 60).unwrap();
        let mut log = StateLog::default();
        let mut output = String::new();
        for (step, label) in case["steps"]
            .as_array()
            .unwrap()
            .iter()
            .zip(case["labels"].as_array().unwrap())
        {
            let mode: AgentMode = serde_json::from_value(step["mode"].clone()).unwrap();
            let at =
                start.with_timezone(&Utc) + Duration::seconds(step["seconds"].as_i64().unwrap());
            let state = MenuState::of(mode);
            if let Some(change) = log.change_to(state) {
                output += &log_line(&at.with_timezone(&zone), &change);
                output.push('\n');
            }
            assert_eq!(log.current(), state);
            assert_eq!(state.description(step["has_failed"] == true), *label);
        }
        assert_eq!(output, case["output"].as_str().unwrap());
    }
}

#[test]
fn a_display_has_the_name_of_the_settings_file() {
    for display in [LedDisplay::Agent, LedDisplay::Battery, LedDisplay::Custom] {
        let settings = json!({"led_display": display.key()});
        assert_eq!(
            Settings::parse(&settings, Path::new("/x")).led_display,
            display
        );
    }
}
