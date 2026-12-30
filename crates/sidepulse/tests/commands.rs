mod common;

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Output;
use std::thread;

use common::home::{one_answer, short_home, sidepulse, socket_in};
use serde_json::{Value, json};

const UNAVAILABLE: &str = "SidePulse daemon unavailable; start it with sidepulse service start";
const STATE: &str = r#"{"ok":true,"snapshot":{"collected_at":"2027-01-04T13:00:05+00:00","sources":[],
    "aggregate":{"mode":"working","mode_label":"Working","active_count":1,"stale_count":0,"representative":null},
    "statuses":[{"provider":"claude","agent_id":"a","display_name":"Demo","mode":"working","updated_at":"2027-01-04T13:00:00+00:00",
    "event_name":"PreToolUse","session_id":"s","cwd":"/repo","tool_name":null,"message":null,"origin":null,"stale":false}],
    "stale_statuses":[]},"runtime":{"t3code":{"enabled":false}}}"#;

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn asked(home: &Path, arguments: &[&str], input: &str, answer: &'static str) -> (Output, Value) {
    let received = one_answer(&socket_in(home), answer);
    let output = sidepulse(home, arguments, &[], input.as_bytes());
    (output, received.join().unwrap())
}

#[test]
fn a_status_is_a_table_or_one_line_of_json() {
    let home = short_home();
    let (output, request) = asked(home.path(), &["status"], "", STATE);
    assert!(output.status.success());
    assert_eq!(request, json!({"v": 1, "type": "get_state"}));
    let table = text(&output.stdout);
    assert!(table.starts_with("SidePulse  aggregate=Working  sessions=1  updated="));
    assert!(table.contains("| claude    | Demo "));
    assert!(!table.contains('\x1b'));
    let home = short_home();
    let (output, _) = asked(home.path(), &["live", "--once", "--json"], "", STATE);
    let lines = text(&output.stdout);
    assert_eq!(lines.lines().count(), 1);
    let snapshot: Value = serde_json::from_str(&lines).unwrap();
    assert_eq!(snapshot["statuses"][0]["age_seconds"], 5.0);
}

#[test]
fn a_live_view_goes_on_until_the_service_is_gone() {
    let home = short_home();
    let socket = socket_in(home.path());
    let listener = UnixListener::bind(&socket).unwrap();
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_to_end(&mut Vec::new()).unwrap();
            stream.write_all(STATE.as_bytes()).unwrap();
        }
        fs::remove_file(socket).unwrap();
    });
    let arguments = ["live", "--json", "--interval", "0.3"];
    let output = sidepulse(home.path(), &arguments, &[], b"");
    server.join().unwrap();
    assert_eq!(text(&output.stdout).lines().count(), 3);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stderr), format!("sidepulse: {UNAVAILABLE}\n"));
}

#[test]
fn without_a_service_status_and_report_fail_and_doctor_goes_on() {
    let home = short_home();
    let output = sidepulse(home.path(), &["status"], &[], b"");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stderr), format!("sidepulse: {UNAVAILABLE}\n"));
    let arguments = ["report", "--scope", "s", "--state", "done"];
    let output = sidepulse(home.path(), &arguments, &[], b"");
    assert_eq!(output.status.code(), Some(1));
    let expected =
        format!("Could not submit status: {UNAVAILABLE}. Check sidepulse service status.\n");
    assert_eq!(text(&output.stderr), expected);
    let output = sidepulse(home.path(), &["doctor"], &[], b"");
    assert!(output.status.success());
    let answer = text(&output.stdout);
    assert!(answer.starts_with("codex:\n  config: "));
    assert!(answer.contains(
        ".codex/config.toml (missing)\n  hooks enabled: False\n  events: -\n  logs: -\n"
    ));
    assert!(answer.ends_with(&format!("background service: {UNAVAILABLE}\n")));
}

#[test]
fn a_doctor_reads_the_hooks_and_changes_no_file() {
    let home = short_home();
    fs::create_dir(home.path().join(".claude")).unwrap();
    let settings = home.path().join(".claude/settings.json");
    let hooks =
        r#"{"hooks":{"Stop":[{"hooks":[{"command":"sidepulse hook-log --log ~/c.jsonl"}]}]}}"#;
    fs::write(&settings, hooks).unwrap();
    let (output, _) = asked(home.path(), &["doctor", "--json"], "", STATE);
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer["providers"].as_array().unwrap().len(), 7);
    let claude = &answer["providers"][1];
    assert_eq!(claude["hook_events"], json!(["Stop"]));
    assert_eq!(claude["log_paths"], json!([home.path().join("c.jsonl")]));
    assert_eq!(answer["t3code"], json!({"enabled": false}));
    assert_eq!(answer["not_checked"], json!(["herdr"]));
    assert_eq!(fs::read_to_string(settings).unwrap(), hooks);
    let names = fs::read_dir(home.path()).unwrap().count();
    assert_eq!(names, 2);
}

#[test]
fn a_report_has_the_fields_of_its_arguments_and_prints_the_answer() {
    let home = short_home();
    let arguments = [
        "report",
        "--scope",
        "s",
        "--state",
        "blocked",
        "--kind",
        "question",
        "--title",
        "T",
        "--msg",
        "- M",
        "--app",
        "a",
        "--id",
        "i",
        "--progress",
        "5",
        "--request-id",
        "r",
    ];
    let (output, request) = asked(home.path(), &arguments, "", r#"{"ok":true,"seq":4}"#);
    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "{\"ok\": true, \"seq\": 4}\n");
    let status = json!({"state": "blocked", "kind": "question", "title": "T", "msg": "- M", "app": "a", "id": "i", "progress": 5});
    let expected = json!({"v": 1, "type": "program_status", "scope": "s", "request_id": "r", "status": status});
    assert_eq!(request, expected);
}

#[test]
fn a_report_comes_from_json_or_from_an_osc_line() {
    let line = "\x1b]7501;state=done:title=SGk=\x07\n";
    for (arguments, input) in [
        (&["report", "--scope", "s", "--osc"][..], line),
        (&["report", "--scope", "s", "--osc", line][..], ""),
        (
            &["report", "--json"][..],
            r#"{"v":1,"type":"program_status","scope":"s","status":{"state":"done","title":"Hi"}}"#,
        ),
    ] {
        let home = short_home();
        let (output, request) = asked(home.path(), arguments, input, r#"{"ok":true}"#);
        assert!(output.status.success());
        assert_eq!(request["status"], json!({"state": "done", "title": "Hi"}));
        assert_eq!(request["scope"], "s");
        assert_eq!(request["request_id"].as_str().unwrap().len(), 36);
    }
}

#[test]
fn a_report_with_wrong_input_never_reaches_the_service() {
    let home = short_home();
    let listener = UnixListener::bind(socket_in(home.path())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let large = format!("[\"{}\"]", "x".repeat(70_000));
    for (arguments, input, code) in [
        (&["--scope", "s"][..], "", 1),
        (&["--state", "done"][..], "", 1),
        (&["--scope", "s", "--state", "other"][..], "", 2),
        (&["--scope", "s", "--state", "done", "--json"][..], "", 2),
        (&["--osc", "x"][..], "", 1),
        (&["--scope", "s", "--osc", "--title", "T"][..], "", 1),
        (&["--scope", "s", "--osc"][..], "text", 1),
        (&["--json"][..], "[1]", 1),
        (&["--json"][..], "{broken", 1),
        (&["--json"][..], large.as_str(), 1),
    ] {
        let arguments = [&["report"], arguments].concat();
        let output = sidepulse(home.path(), &arguments, &[], input.as_bytes());
        assert_eq!(output.status.code(), Some(code), "{arguments:?}");
        assert!(output.stdout.is_empty());
        assert!(!text(&output.stderr).contains("xxx"));
    }
    assert!(listener.accept().is_err());
}

#[test]
fn help_and_version_need_no_service() {
    let home = short_home();
    let output = sidepulse(home.path(), &["version"], &[], b"");
    assert!(text(&output.stdout).starts_with("sidepulse "));
    let output = sidepulse(home.path(), &[], &[], b"");
    assert!(output.status.success());
    assert!(text(&output.stdout).contains("doctor"));
}

#[test]
fn the_table_is_as_wide_as_the_terminal() {
    for (columns, width) in [("80", 80), ("90", 90), ("0", 120), ("wide", 120)] {
        let home = short_home();
        let received = one_answer(&socket_in(home.path()), STATE);
        let env = [("COLUMNS", columns)];
        let output = sidepulse(home.path(), &["status"], &env, b"");
        received.join().unwrap();
        let line = text(&output.stdout).lines().nth(2).unwrap().to_owned();
        assert_eq!(line, "=".repeat(width));
    }
}

#[test]
fn an_interval_is_a_positive_number() {
    let home = short_home();
    for interval in ["0", "-1", "nan", "inf", "x"] {
        let argument = format!("--interval={interval}");
        let output = sidepulse(home.path(), &["live", &argument], &[], b"");
        assert_eq!(output.status.code(), Some(2), "{interval}");
        assert!(text(&output.stderr).contains("positive finite number"));
    }
}

#[test]
fn the_longest_osc_line_fits_with_its_line_end() {
    let start = "\x1b]7501;state=done:other=";
    let line = format!("{start}{}\r\n", "x".repeat(4096 - start.len()));
    let home = short_home();
    let arguments = ["report", "--scope", "s", "--osc"];
    let (output, request) = asked(home.path(), &arguments, &line, r#"{"ok":true}"#);
    assert!(output.status.success());
    assert_eq!(request["status"], json!({"state": "done"}));
}
