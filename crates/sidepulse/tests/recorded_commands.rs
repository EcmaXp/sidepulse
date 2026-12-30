use std::ffi::OsString;
use std::fs;

use chrono::Utc;
use serde_json::{Value, json};
use sidepulse::agents::detect_configs;
use sidepulse::osc::parse_osc;
use sidepulse::status_view::{ViewOptions, render};
use sidepulse::user_files::UserFiles;
use sidepulse_core::MonitorSnapshot;

const HOME: &str = "{home}";

fn cases(name: &str, committed: &str) -> Vec<Value> {
    let recorded = std::env::var("SIDEPULSE_RECORDED_CASES")
        .map(|folder| fs::read_to_string(format!("{folder}/{name}")).unwrap());
    let cases: Vec<Value> = serde_json::from_str(recorded.as_deref().unwrap_or(committed)).unwrap();
    assert!(!cases.is_empty());
    cases
}

#[test]
fn the_status_table_looks_as_in_python() {
    let committed = include_str!("../resources/parity/python-status-views.json");
    for case in cases("python-status-views.json", committed) {
        let snapshot: MonitorSnapshot = serde_json::from_value(case["snapshot"].clone()).unwrap();
        assert_eq!(snapshot.to_json(), case["snapshot"]);
        let options = ViewOptions {
            shows_all: case["all"] == true,
            has_color: case["color"] == true,
            columns: case["columns"].as_u64().unwrap() as usize,
        };
        let view = render(&snapshot, &options, &Utc);
        assert_eq!(view, case["view"].as_str().unwrap());
    }
}

#[test]
fn an_osc_line_is_read_or_refused_as_in_python() {
    let committed = include_str!("../resources/parity/python-osc-lines.json");
    for case in cases("python-osc-lines.json", committed) {
        let answer = match parse_osc(case["line"].as_str().unwrap()) {
            Ok(status) => json!({"line": case["line"], "status": status}),
            Err(error) => json!({"line": case["line"], "error": error.to_string()}),
        };
        assert_eq!(answer, case);
    }
}

fn sorted(config: &mut Value) {
    for key in ["hook_events", "log_paths"] {
        let items = config[key].as_array_mut().unwrap();
        items.sort_by_key(ToString::to_string);
        items.dedup();
    }
}

#[test]
fn the_hooks_of_every_agent_are_found_as_in_python() {
    let committed = include_str!("../resources/parity/python-agent-configs.json");
    for case in cases("python-agent-configs.json", committed) {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().to_str().unwrap();
        for (name, text) in case["files"].as_object().unwrap() {
            let path = folder.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text.as_str().unwrap().replace(HOME, home)).unwrap();
        }
        let files = UserFiles::find(|name| (name == "HOME").then(|| OsString::from(home)));
        let found: Vec<Value> = detect_configs(&files.unwrap())
            .iter()
            .map(|config| {
                let text = config.to_json().to_string().replace(home, HOME);
                let mut config = serde_json::from_str(&text).unwrap();
                sorted(&mut config);
                config
            })
            .collect();
        let mut expected = case["configs"].clone();
        expected.as_array_mut().unwrap().iter_mut().for_each(sorted);
        assert_eq!(Value::Array(found), expected, "{}", case["files"]);
    }
}
