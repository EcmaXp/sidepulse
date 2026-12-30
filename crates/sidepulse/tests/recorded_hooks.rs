use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sidepulse::hook::{HookCall, HookWorld, log_hook};
use sidepulse::user_files::UserFiles;
use sidepulse_core::ProcessInfo;
use tempfile::TempDir;

const HOME: &str = "{home}";
const REQUEST_ID: &str = "00000000-0000-0000-0000-000000000007";

fn cases() -> Vec<Value> {
    let committed = include_str!("../resources/parity/python-hooks.json");
    let text = match std::env::var("SIDEPULSE_RECORDED_CASES") {
        Ok(folder) => fs::read_to_string(format!("{folder}/python-hooks.json")).unwrap(),
        Err(_) => committed.to_owned(),
    };
    serde_json::from_str(&text).unwrap()
}

fn environment(case: &Value) -> HashMap<String, String> {
    case["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| (name.clone(), value.as_str().unwrap().to_owned()))
        .collect()
}

fn processes(case: &Value) -> Vec<ProcessInfo> {
    serde_json::from_value(case["processes"].clone()).unwrap()
}

fn rows_of(home: &Path, case: &Value) -> BTreeMap<String, Vec<Value>> {
    let provider = case["provider"].as_str().unwrap();
    let state = ".local/state/sidepulse/agent-monitor";
    let logs = [
        format!("logs/{provider}.jsonl"),
        "logs/my grok.jsonl".into(),
        format!("{state}/grok.jsonl"),
        format!("{state}/event-status.jsonl"),
    ];
    logs.into_iter()
        .filter_map(|name| {
            let text = fs::read_to_string(home.join(&name)).ok()?;
            let known = if case["files"].get(&name).is_some() {
                4
            } else {
                0
            };
            let rows: Vec<Value> = text
                .lines()
                .skip(known)
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            (!rows.is_empty()).then_some((name, rows))
        })
        .collect()
}

fn without_parse_error(rows: &mut Value) {
    for log in rows.as_object_mut().unwrap().values_mut() {
        for row in log.as_array_mut().unwrap() {
            let event = if row["event"].is_object() {
                &mut row["event"]
            } else {
                row
            };
            if let Some(fields) = event.as_object_mut() {
                fields.remove("parse_error");
            }
        }
    }
}

fn folder_with_a_name_as_long_as_in_python() -> TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("tmp").rand_bytes(8).tempdir().unwrap()
}

fn answer_of(case: &Value) -> Value {
    let folder = folder_with_a_name_as_long_as_in_python();
    let home = folder.path();
    for (name, text) in case["files"].as_object().unwrap() {
        let path = home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text.as_str().unwrap()).unwrap();
    }
    let provider = case["provider"].as_str().unwrap();
    let call = HookCall {
        provider: provider.to_owned(),
        log: home.join(format!("logs/{provider}.jsonl")),
        event: case["event"].as_str().map(str::to_owned),
    };
    let reports = RefCell::new(Vec::new());
    let home_text = home.to_str().unwrap();
    let ancestry = || processes(case);
    let send = |report: &Value| reports.borrow_mut().push(report.clone());
    let files = |name: &str| (name == "HOME").then(|| OsString::from(home_text));
    let world = HookWorld {
        env: environment(case),
        files: UserFiles::find(files).unwrap(),
        now: DateTime::<Utc>::from_timestamp_millis(1_799_067_605_250).unwrap(),
        host: "host".into(),
        request_id: REQUEST_ID.into(),
        ancestry: &ancestry,
        send: &send,
    };
    let input = case["input"].as_str().unwrap().replace(HOME, home_text);
    log_hook(&call, input.as_bytes(), &world);
    let answer = json!({
        "output": call.answer().map_or(String::new(), |answer| format!("{answer}\n")),
        "rows": rows_of(home, case),
        "reports": reports.borrow().clone(),
    });
    serde_json::from_str(&answer.to_string().replace(home_text, HOME)).unwrap()
}

fn shortened(value: &Value) -> String {
    value.to_string().chars().take(300).collect()
}

fn differences(path: &str, python: &Value, rust: &Value, found: &mut Vec<String>) {
    match (python, rust) {
        (Value::Object(left), Value::Object(right)) => {
            for key in left
                .keys()
                .chain(right.keys().filter(|key| !left.contains_key(*key)))
            {
                let (left, right) = (python.get(key), rust.get(key));
                let missing = json!("(missing)");
                differences(
                    &format!("{path}/{key}"),
                    left.unwrap_or(&missing),
                    right.unwrap_or(&missing),
                    found,
                );
            }
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => {
            for (index, (left, right)) in left.iter().zip(right).enumerate() {
                differences(&format!("{path}/{index}"), left, right, found);
            }
        }
        _ if python != rust => found.push(format!(
            "{path}\n  python {}\n  rust   {}",
            shortened(python),
            shortened(rust)
        )),
        _ => {}
    }
}

#[test]
fn every_provider_is_logged_and_reported_as_in_python() {
    let cases = cases();
    assert!(!cases.is_empty());
    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let mut python = json!({
            "output": case["output"],
            "rows": case["rows"],
            "reports": case["reports"],
        });
        let mut rust = answer_of(case);
        without_parse_error(&mut python["rows"]);
        without_parse_error(&mut rust["rows"]);
        let mut found = Vec::new();
        differences("", &python, &rust, &mut found);
        if !found.is_empty() {
            failures.push(format!(
                "case {index} ({} {}): {}\n{}",
                case["provider"],
                case["event"],
                shortened(&case["input"]),
                found.join("\n")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} differ, first:\n{}",
        failures.len(),
        cases.len(),
        failures
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
