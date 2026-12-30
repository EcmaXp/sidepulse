use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const STATE: &str = "sidepulse/agent-monitor";
const MAX_FOLDER_LENGTH: usize = 42;
const STOP: &str =
    r#"{"hook_event_name":"Stop","session_id":"s-1","last_assistant_message":"Secret words."}"#;

#[expect(clippy::disallowed_methods)]
fn hook_log(home: &Path, arguments: &[&str], env: &[(&str, &str)], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sidepulse"))
        .arg("hook-log")
        .args(arguments)
        .env_clear()
        .env("HOME", home)
        .env("XDG_STATE_HOME", home)
        .envs(env.iter().copied())
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn claude(home: &Path, env: &[(&str, &str)], input: &[u8]) -> Output {
    let log = home.join("claude.jsonl");
    let arguments = ["--provider", "claude", "--log", log.to_str().unwrap()];
    hook_log(home, &arguments, env, input)
}

fn assert_silent_success(output: &Output) {
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

fn socket_in(home: &Path) -> PathBuf {
    let state = home.join(STATE);
    fs::create_dir_all(&state).unwrap();
    state.join("program-status.sock")
}

fn short_home() -> TempDir {
    let folders = [
        std::env::temp_dir(),
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        PathBuf::from("/tmp"),
    ];
    let folder = folders
        .iter()
        .find(|folder| folder.is_dir() && folder.as_os_str().len() <= MAX_FOLDER_LENGTH)
        .unwrap();
    tempfile::Builder::new()
        .prefix("h")
        .tempdir_in(folder)
        .unwrap()
}

fn one_answer(socket: &Path, answer: &'static str) -> JoinHandle<Value> {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        if answer.ends_with('\n') {
            let mut byte = [0];
            while byte != *b"\n" && stream.read(&mut byte).unwrap() > 0 {
                request.extend(byte);
            }
        } else {
            stream.read_to_end(&mut request).unwrap();
        }
        stream.write_all(answer.as_bytes()).unwrap();
        serde_json::from_slice(&request).unwrap()
    })
}

#[test]
fn wrong_arguments_never_stop_the_tool_of_the_agent() {
    let home = short_home();
    let wrong: [&[&str]; 5] = [
        &[],
        &["--provider", "claude"],
        &["--provider", "nobody", "--log", "x"],
        &["--log", "x", "--provider"],
        &["--help"],
    ];
    for arguments in wrong {
        let output = hook_log(home.path(), arguments, &[], STOP.as_bytes());
        assert!(output.status.success(), "{arguments:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage:"));
    }
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn broken_input_ends_in_silence_and_without_the_words_of_the_user() {
    let home = short_home();
    let deep = "[".repeat(200_000);
    let cut = &STOP.as_bytes()[..STOP.len() - 3];
    for input in [&b""[..], cut, b"\xff\xfe\0", deep.as_bytes(), b"null"] {
        assert_silent_success(&claude(home.path(), &[], input));
    }
}

#[test]
fn a_huge_event_is_logged_and_reported_in_small() {
    let home = short_home();
    let received = one_answer(&socket_in(home.path()), r#"{"ok":true}"#);
    let huge = "word ".repeat(4_000_000);
    let event = json!({"hook_event_name": "PostToolUse", "session_id": "s-1", "tool_name": "Read",
        "tool_response": {"text": huge}, "message": huge});
    assert_silent_success(&claude(home.path(), &[], event.to_string().as_bytes()));
    let report = received.join().unwrap();
    assert_eq!(report["status"]["state"], "working");
    assert!(report.to_string().len() < 4096);
    let audit = fs::read_to_string(home.path().join(STATE).join("event-status.jsonl")).unwrap();
    assert!(audit.len() < 4096);
}

#[test]
fn a_service_that_never_answers_is_left_after_a_moment() {
    let home = short_home();
    let _listener = UnixListener::bind(socket_in(home.path())).unwrap();
    let started = Instant::now();
    assert_silent_success(&claude(home.path(), &[], STOP.as_bytes()));
    assert!(started.elapsed() < Duration::from_millis(900));
    assert!(home.path().join("claude.jsonl").exists());
}

#[test]
fn antigravity_always_gets_the_answer_that_leaves_its_rules_alone() {
    let home = short_home();
    for (event, answer) in [
        ("PreToolUse", "{\"decision\":\"allow\"}\n"),
        ("Stop", "{}\n"),
        ("Unknown", "{}\n"),
    ] {
        for input in [r#"{"conversationId":"c"}"#, "{broken", ""] {
            let arguments = [
                "--provider=antigravity",
                "--log=~/a.jsonl",
                "--event",
                event,
            ];
            let output = hook_log(home.path(), &arguments, &[], input.as_bytes());
            assert!(output.status.success());
            assert_eq!(String::from_utf8_lossy(&output.stdout), answer);
            assert!(output.stderr.is_empty());
        }
    }
    assert!(home.path().join("a.jsonl").exists());
}

#[test]
fn a_folder_that_cannot_be_written_does_not_stop_the_report() {
    let home = short_home();
    let received = one_answer(&socket_in(home.path()), r#"{"ok":false,"error":"no"}"#);
    fs::create_dir(home.path().join("claude.jsonl")).unwrap();
    assert_silent_success(&claude(home.path(), &[], STOP.as_bytes()));
    assert_eq!(received.join().unwrap()["type"], "program_status");
}

fn digest(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn an_agent_in_a_herdr_pane_reports_for_its_terminal() {
    let home = short_home();
    let received = one_answer(&socket_in(home.path()), r#"{"ok":true}"#);
    let herdr = home.path().join("herdr.sock");
    let asked = one_answer(
        &herdr,
        "{\"result\":{\"pane\":{\"terminal_id\":\"t-1\"}}}\n",
    );
    let env = [
        ("HERDR_SOCKET_PATH", herdr.to_str().unwrap()),
        ("HERDR_PANE_ID", "p-1"),
    ];
    assert_silent_success(&claude(home.path(), &env, STOP.as_bytes()));
    assert_eq!(asked.join().unwrap()["params"]["pane_id"], "p-1");
    let report = received.join().unwrap();
    let endpoint = herdr.canonicalize().unwrap();
    let scope = format!(
        "herdr-{}-{}",
        digest(endpoint.to_str().unwrap()),
        digest("t-1")
    );
    assert_eq!(report["scope"], scope);
    assert_eq!(report["_hook_scope"], format!("claude-{}", digest("s-1")));
}

#[test]
fn a_herdr_pane_that_is_gone_keeps_the_log_and_sends_nothing() {
    let home = short_home();
    let listener = UnixListener::bind(socket_in(home.path())).unwrap();
    listener.set_nonblocking(true).unwrap();
    let env = [
        ("HERDR_SOCKET_PATH", "/nonexistent"),
        ("HERDR_PANE_ID", "p-1"),
    ];
    assert_silent_success(&claude(home.path(), &env, STOP.as_bytes()));
    assert!(home.path().join("claude.jsonl").exists());
    assert!(listener.accept().is_err());
}
