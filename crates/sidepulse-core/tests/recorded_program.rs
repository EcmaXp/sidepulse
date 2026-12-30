use std::time::Duration;

use chrono::DateTime;
use serde_json::{Value, json};
use sidepulse_core::{Moment, ProgramState, validate_update};

fn recorded(name: &str, committed: &str) -> Vec<Value> {
    let text = match std::env::var_os("SIDEPULSE_RECORDED_CASES") {
        Some(folder) => std::fs::read_to_string(std::path::Path::new(&folder).join(name)).unwrap(),
        None => committed.to_owned(),
    };
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    cases
}

fn unfolded(mut value: Value) -> Value {
    if let Some(times) = value["extra"]["times"].as_u64() {
        let text = value["extra"]["repeat"].as_str().unwrap().to_owned();
        value["extra"] = text.repeat(times as usize).into();
    }
    value
}

#[test]
fn updates_are_accepted_and_refused_as_in_python() {
    let cases = recorded(
        "python-program-updates.json",
        include_str!("../resources/parity/python-program-updates.json"),
    );
    for case in cases {
        let value = unfolded(case["value"].clone());
        match validate_update(&value) {
            Ok(update) => {
                let mut actual = serde_json::to_value(update).unwrap();
                actual["v"] = 1.into();
                actual["type"] = "program_status".into();
                assert_eq!(actual, case["update"], "{}", case["value"]);
            }
            Err(error) => assert_eq!(error.to_string(), case["error"], "{}", case["value"]),
        }
    }
}

fn replay(case: &Value) -> Result<(), String> {
    let mut state = ProgramState::new(case["publisher"].as_str().unwrap());
    let mut at = Moment {
        unix_ms: case["start_ms"].as_u64().unwrap(),
        monotonic: Duration::from_secs(100),
    };
    for (index, step) in case["steps"].as_array().unwrap().iter().enumerate() {
        let passed_ms = step["passed_ms"].as_u64().unwrap();
        at.unix_ms += passed_ms;
        at.monotonic += Duration::from_millis(passed_ms);
        let mut expected = json!({"passed_ms": passed_ms});
        for key in ["report", "answer", "error", "snapshot", "pending"] {
            if let Some(value) = step.get(key) {
                expected[key] = value.clone();
            }
        }
        let mut actual = json!({"passed_ms": passed_ms});
        if let Some(report) = step.get("report") {
            actual["report"] = report.clone();
            match state.submit(report, at) {
                Ok(ack) => actual["answer"] = ack.to_json(),
                Err(error) => actual["error"] = error.to_string().into(),
            }
        } else if let Some(decision) = step["decision"].as_str() {
            let pending = state.pending_approvals();
            for approval in &pending {
                state
                    .resolve_approval(approval, decision == "approved", at)
                    .unwrap();
            }
            actual["pending"] = pending
                .into_iter()
                .map(|approval| {
                    json!({
                        "scope": approval.scope, "seq": approval.seq, "session": approval.session,
                        "turn": approval.turn, "call": approval.call,
                    })
                })
                .collect();
        } else {
            state.check_tool_waits(at.monotonic);
        }
        if step.get("snapshot").is_some() {
            let now = DateTime::from_timestamp_millis(at.unix_ms as i64).unwrap();
            actual["snapshot"] = state.snapshot(now, 3600.0).to_json();
        }
        if actual != expected {
            return Err(format!(
                "step {index}\n  python {expected}\n  rust   {actual}"
            ));
        }
    }
    Ok(())
}

#[test]
fn sequences_of_reports_end_in_the_same_state_as_in_python() {
    let cases = recorded(
        "python-program-sequences.json",
        include_str!("../resources/parity/python-program-sequences.json"),
    );
    let empty_folder = tempfile::tempdir().unwrap();
    std::env::set_current_dir(empty_folder.path()).unwrap();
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
        "{} of {} sequences differ, first:\n{}",
        failures.len(),
        cases.len(),
        failures[0]
    );
}
