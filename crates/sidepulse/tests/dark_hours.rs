use std::path::Path;

use serde_json::{Value, json};
use sidepulse::settings::{DarkHours, LocalTime, Settings};
use sidepulse_core::AgentMode;

const MONDAY: u8 = 0;
const TUESDAY: u8 = 1;
const SUNDAY: u8 = 6;

fn dark_hours(document: Value) -> DarkHours {
    let document = json!({"dark_hours": document});
    Settings::parse(&document, Path::new("/nonexistent")).dark_hours
}

fn is_dark(hours: &DarkHours, weekday: u8, hour: u16, minute: u16) -> bool {
    let minute = hour * 60 + minute;
    hours.is_active(LocalTime { weekday, minute })
}

#[test]
fn a_window_within_a_day_ends_before_its_last_minute() {
    let hours = dark_hours(json!({"enabled": true, "start_minute": 60, "end_minute": 120}));
    assert!(!is_dark(&hours, MONDAY, 0, 59));
    assert!(is_dark(&hours, MONDAY, 1, 0));
    assert!(is_dark(&hours, MONDAY, 1, 59));
    assert!(!is_dark(&hours, MONDAY, 2, 0));
}

#[test]
fn a_window_over_midnight_belongs_to_the_day_it_starts() {
    let hours = dark_hours(json!({
        "enabled": true, "start_minute": 1320, "end_minute": 390, "weekdays": [MONDAY],
    }));
    assert!(is_dark(&hours, MONDAY, 22, 0));
    assert!(is_dark(&hours, TUESDAY, 6, 29));
    assert!(!is_dark(&hours, TUESDAY, 6, 30));
    assert!(!is_dark(&hours, MONDAY, 3, 0));
    assert!(!is_dark(&hours, SUNDAY, 23, 0));
}

#[test]
fn equal_times_last_a_whole_day() {
    let hours = dark_hours(json!({
        "enabled": true, "start_minute": 600, "end_minute": 600, "weekdays": [SUNDAY],
    }));
    assert!(is_dark(&hours, SUNDAY, 10, 0));
    assert!(is_dark(&hours, MONDAY, 9, 59));
    assert!(!is_dark(&hours, MONDAY, 10, 0));
}

#[test]
fn only_the_chosen_alerts_shine_in_the_dark() {
    let waiting = dark_hours(json!({"enabled": true, "allow_waiting": true}));
    assert!(waiting.allows_alert(AgentMode::WaitingForInput));
    assert!(!waiting.allows_alert(AgentMode::BlockedError));
    let errors = dark_hours(json!({"enabled": true, "allow_error": true}));
    assert!(errors.allows_alert(AgentMode::BlockedError));
    assert!(!errors.allows_alert(AgentMode::WaitingForInput));
    assert!(!errors.allows_alert(AgentMode::Working));
}

#[test]
fn dark_hours_are_off_unless_they_are_switched_on() {
    assert!(!is_dark(&dark_hours(json!({})), MONDAY, 3, 0));
}
