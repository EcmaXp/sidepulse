use serde_json::Value;
use sidepulse_core::AgentMode;
use sidepulse_device::animations::program_for_style;
use sidepulse_device::battery::{BatteryState, program_for_battery};

fn cases(recorded: &str) -> Vec<Value> {
    serde_json::from_str(recorded).unwrap()
}

fn number(case: &Value, key: &str) -> u64 {
    case[key].as_u64().unwrap()
}

fn differences(cases: &[Value], program: impl Fn(&Value) -> String) -> Vec<String> {
    cases
        .iter()
        .filter_map(|case| {
            let actual = program(case);
            (case["program"] != actual.as_str()).then(|| format!("{case}\n  rust: {actual:?}"))
        })
        .collect()
}

fn assert_all_match(cases: &[Value], program: impl Fn(&Value) -> String) {
    assert!(!cases.is_empty());
    let differences = differences(cases, program);
    assert!(
        differences.is_empty(),
        "{} of {} programs differ, first:\n{}",
        differences.len(),
        cases.len(),
        differences[0]
    );
}

#[test]
fn agent_programs_match_the_python_program() {
    let cases = cases(include_str!("../resources/parity/python-led-programs.json"));
    assert_all_match(&cases, |case| {
        let mode: AgentMode = serde_json::from_value(case["mode"].clone()).unwrap();
        program_for_style(
            mode,
            number(case, "led_count") as usize,
            number(case, "brightness") as u8,
            case["style"].as_str().unwrap(),
            case["custom"].as_str().unwrap(),
        )
        .unwrap()
    });
}

#[test]
fn battery_programs_match_the_python_program() {
    let cases = cases(include_str!(
        "../resources/parity/python-battery-programs.json"
    ));
    assert_all_match(&cases, |case| {
        program_for_battery(
            BatteryState {
                percent: number(case, "percent") as i32,
                is_plugged: case["is_plugged"].as_bool().unwrap(),
                is_charging: case["is_charging"].as_bool().unwrap(),
                is_charged: case["is_charged"].as_bool().unwrap(),
                adapter_watts: number(case, "adapter_watts") as f64,
                full_charge_watts: number(case, "full_charge_watts") as f64,
            },
            number(case, "led_count") as usize,
            360,
            number(case, "brightness") as u8,
        )
    });
}
