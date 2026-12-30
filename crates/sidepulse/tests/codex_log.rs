mod common;

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;
use common::{QuietSensors, RecordedLeds, outputs};
use nix::sys::stat::Mode;
use nix::unistd::mkfifo;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sidepulse::codex_log::decisions;
use sidepulse::rehearsal;
use sidepulse::runtime::{Runtime, StartGrace};
use sidepulse::service::Service;
use sidepulse::session_files::SessionFiles;
use sidepulse_core::{Moment, Producer, ProgramState, hook_report, parse_hook_line};
use tempfile::TempDir;

const AT: Moment = Moment {
    unix_ms: 1_800_000_000_500,
    monotonic: Duration::ZERO,
};

const SCHEMA: &str = "CREATE TABLE logs (id INTEGER PRIMARY KEY AUTOINCREMENT, \
    ts INTEGER, ts_nanos INTEGER, thread_id TEXT, target TEXT, feedback_log_body TEXT); \
    CREATE INDEX idx_logs_ts ON logs(ts DESC, ts_nanos DESC, id DESC); \
    CREATE INDEX idx_logs_thread_id_ts ON logs(thread_id, ts DESC, ts_nanos DESC, id DESC);";
const SESSION: &str = "thread";

fn report(event: &str, call: Option<&str>, status: Value) -> Value {
    json!({
        "v": 1, "type": "program_status", "scope": "codex", "status": status,
        "context": {"provider": "codex", "session_id": "thread", "event_name": event, "title": "Task"},
        "_codex_command": {"turn": "turn-1", "command": "digest", "call": call},
    })
}

fn waiting() -> ProgramState {
    let mut state = ProgramState::new("observer-1");
    let working = json!({"state": "working"});
    state
        .submit(&report("PreToolUse", Some("call-1"), working), AT)
        .unwrap();
    let wait = json!({"state": "blocked", "kind": "permission", "msg": "Allow?", "app": "codex"});
    state
        .submit(&report("PermissionRequest", None, wait), AT)
        .unwrap();
    assert!(state.needs_attention());
    state
}

struct Log {
    folder: TempDir,
    writer: Connection,
}

impl Log {
    fn path(&self) -> &Path {
        self.folder.path()
    }
}

fn log(rows: &[(i64, i64, &str, &str)]) -> Log {
    let home = tempfile::tempdir().unwrap();
    let log = Connection::open(home.path().join("logs_2.sqlite")).unwrap();
    log.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    log.execute_batch(SCHEMA).unwrap();
    for (seconds, nanos, thread, body) in rows {
        log.execute(
            "INSERT INTO logs (ts, ts_nanos, thread_id, target, feedback_log_body) \
             VALUES (?1, ?2, ?3, 'codex_core::session::handlers', ?4)",
            params![seconds, nanos, thread, body],
        )
        .unwrap();
    }
    Log {
        folder: home,
        writer: log,
    }
}

fn approval(call: &str, turn: &str, decision: &str) -> String {
    format!(
        r#"Submission op=ExecApproval {{ id: "{call}", turn_id: Some("{turn}"), decision: {decision} }}"#
    )
}

fn mode_after(home: &Path) -> String {
    let mut state = waiting();
    for (pending, is_approved) in decisions(home, &state.pending_approvals()) {
        state.resolve_approval(&pending, is_approved, AT).unwrap();
    }
    let status = &state.statuses(0.0)[0];
    assert_eq!(status.display_name, "Task (thread)");
    status.mode.key().to_owned()
}

#[test]
fn a_logged_decision_ends_the_wait() {
    for (decision, mode) in [
        ("approved", "tool_running"),
        ("approved_for_session", "tool_running"),
        ("approved_with_amendment", "tool_running"),
        ("denied", "working"),
        ("abort", "working"),
    ] {
        let body = approval("call-1", "turn-1", decision);
        let home = log(&[(1_800_000_000, 500_000_000, "thread", &body)]);
        assert_eq!(mode_after(home.path()), mode, "{decision}");
    }
}

#[test]
fn a_decision_in_unknown_words_keeps_the_wait() {
    for decision in [
        "approved_with_amendment_of_tomorrow",
        r#"approved_with_amendment { proposed_execpolicy_amendment: ["ls"] }"#,
        "Approved",
        "",
    ] {
        let body = approval("call-1", "turn-1", decision);
        let home = log(&[(1_800_000_001, 0, "thread", &body)]);
        assert_eq!(mode_after(home.path()), "waiting_for_input", "{decision}");
    }
}

#[test]
fn a_decision_for_something_else_keeps_the_wait() {
    let other_call = approval("call-2", "turn-1", "approved");
    let other_turn = approval("call-1", "turn-2", "approved");
    let right = approval("call-1", "turn-1", "approved");
    let unknown = approval("call-1", "turn-1", "postponed");
    let home = log(&[
        (1_800_000_001, 0, "thread", &other_call),
        (1_800_000_001, 0, "thread", &other_turn),
        (1_800_000_001, 0, "other-thread", &right),
        (1_800_000_000, 499_000_000, "thread", &right),
        (1_800_000_001, 0, "thread", &unknown),
    ]);
    assert_eq!(mode_after(home.path()), "waiting_for_input");
}

#[test]
fn a_decision_is_read_while_codex_still_writes_the_log() {
    let body = approval("call-1", "turn-1", "approved");
    let home = log(&[(1_800_000_001, 0, SESSION, &body)]);
    home.writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(mode_after(home.path()), "tool_running");
}

#[test]
fn a_log_that_codex_has_closed_is_left_alone() {
    let body = approval("call-1", "turn-1", "approved");
    let Log { folder, writer } = log(&[(1_800_000_001, 0, SESSION, &body)]);
    drop(writer);
    for side in ["logs_2.sqlite-shm", "logs_2.sqlite-wal"] {
        let _ = fs::remove_file(folder.path().join(side));
    }
    assert_eq!(mode_after(folder.path()), "waiting_for_input");
    let names: Vec<_> = fs::read_dir(folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["logs_2.sqlite"]);
}

#[test]
fn only_the_newest_log_counts() {
    let body = approval("call-1", "turn-1", "approved");
    let home = log(&[(1_800_000_001, 0, "thread", &body)]);
    let old = std::fs::File::open(home.path().join("logs_2.sqlite")).unwrap();
    old.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000))
        .unwrap();
    std::fs::write(home.path().join("logs_1.sqlite"), "").unwrap();
    assert_eq!(mode_after(home.path()), "waiting_for_input");
}

#[test]
fn a_missing_or_broken_log_keeps_the_wait() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(mode_after(home.path()), "waiting_for_input");
    std::fs::write(home.path().join("logs_3.sqlite"), "no database").unwrap();
    assert_eq!(mode_after(home.path()), "waiting_for_input");
}

#[test]
fn an_answer_that_arrives_after_a_new_report_is_ignored() {
    let body = approval("call-1", "turn-1", "approved");
    let home = log(&[(1_800_000_001, 0, "thread", &body)]);
    let mut state = waiting();
    let pending = state.pending_approvals();
    let question = json!({"state": "blocked", "kind": "question", "msg": "Which one?"});
    state.submit(&report("Stop", None, question), AT).unwrap();
    for (pending, is_approved) in decisions(home.path(), &pending) {
        state.resolve_approval(&pending, is_approved, AT).unwrap();
    }
    assert_eq!(
        state.statuses(0.0)[0].message.as_deref(),
        Some("Which one?")
    );
}

#[test]
fn a_finished_call_no_longer_competes_with_the_open_one() {
    let mut state = waiting();
    let working = json!({"state": "working"});
    for (event, call) in [("PreToolUse", "call-2"), ("PostToolUse", "call-1")] {
        state
            .submit(&report(event, Some(call), working.clone()), AT)
            .unwrap();
    }
    let wait = json!({"state": "blocked", "kind": "permission"});
    state
        .submit(&report("PermissionRequest", None, wait), AT)
        .unwrap();
    assert_eq!(state.pending_approvals()[0].call, "call-2");
}

#[test]
fn two_open_calls_with_the_same_command_are_ambiguous() {
    let mut state = waiting();
    let working = json!({"state": "working"});
    state
        .submit(&report("PreToolUse", Some("call-2"), working), AT)
        .unwrap();
    let wait = json!({"state": "blocked", "kind": "permission"});
    state
        .submit(&report("PermissionRequest", None, wait), AT)
        .unwrap();
    assert!(state.pending_approvals().is_empty());
}

fn hook(event: &str, call: Option<&str>, tool: &str) -> Value {
    let line = json!({"logged_at": "2027-01-04T12:00:00Z", "event": {
        "hook_event_name": event, "session_id": SESSION, "turn_id": "turn-1", "tool_name": tool,
        "tool_use_id": call, "tool_input": {"command": "echo secret-word"},
    }});
    let event = parse_hook_line("codex", &line, Utc::now()).unwrap();
    let producer = Producer {
        host: "host".into(),
        request_id: String::new(),
        pane_scope: None,
    };
    let facts = SessionFiles::new(Path::new("/nonexistent"));
    let mut report = hook_report("codex", &event, &facts, producer)
        .unwrap()
        .unwrap();
    report.as_object_mut().unwrap().remove("request_id");
    report
}

fn mode_of(state: &ProgramState) -> &'static str {
    state.statuses(0.0)[0].mode.key()
}

fn poll(state: &mut ProgramState, home: &Path, at: Moment) {
    for (pending, is_approved) in decisions(home, &state.pending_approvals()) {
        state.resolve_approval(&pending, is_approved, at).unwrap();
    }
}

fn after(seconds: u64) -> Moment {
    Moment {
        unix_ms: AT.unix_ms + seconds * 1000,
        monotonic: Duration::from_secs(seconds),
    }
}

#[test]
fn the_hooks_of_codex_lead_to_its_decision_and_send_no_command() {
    let mut state = ProgramState::new("observer-1");
    for (event, call) in [("PreToolUse", Some("call-1")), ("PermissionRequest", None)] {
        let report = hook(event, call, "Bash");
        assert!(report["_codex_command"]["command"].is_string());
        assert!(!report["_codex_command"].to_string().contains("secret-word"));
        state.submit(&report, AT).unwrap();
    }
    assert_eq!(mode_of(&state), "waiting_for_input");
    let body = approval("call-1", "turn-1", "approved");
    let home = log(&[(1_800_000_001, 0, SESSION, &body)]);
    poll(&mut state, home.path(), after(1));
    assert_eq!(mode_of(&state), "tool_running");
}

#[test]
fn an_older_decision_never_ends_a_newer_wait() {
    let first = approval("call-1", "turn-1", "approved");
    let second = approval("call-2", "turn-1", "approved");
    let late = 1_800_000_100;
    let old_only = log(&[(late, 0, SESSION, &first)]);
    let both = log(&[(late, 0, SESSION, &first), (late, 1, SESSION, &second)]);
    let mut state = ProgramState::new("observer-1");
    let submit = |state: &mut ProgramState, event, call, tool, seconds| {
        state
            .submit(&hook(event, call, tool), after(seconds))
            .unwrap();
    };
    submit(&mut state, "PreToolUse", Some("call-1"), "Bash", 0);
    submit(&mut state, "PermissionRequest", None, "Bash", 1);
    let first_wait = state.pending_approvals();
    submit(&mut state, "PostToolUse", Some("call-1"), "Bash", 2);
    submit(&mut state, "PreToolUse", Some("call-2"), "Bash", 3);
    submit(&mut state, "PermissionRequest", None, "Bash", 4);
    poll(&mut state, old_only.path(), after(5));
    assert_eq!(mode_of(&state), "waiting_for_input");
    for (pending, is_approved) in decisions(old_only.path(), &first_wait) {
        state
            .resolve_approval(&pending, is_approved, after(5))
            .unwrap();
    }
    assert_eq!(mode_of(&state), "waiting_for_input");
    submit(&mut state, "PreToolUse", Some("q"), "request_user_input", 6);
    poll(&mut state, both.path(), after(7));
    assert_eq!(mode_of(&state), "waiting_for_input");
    let row = state.statuses(0.0).remove(0);
    assert_eq!(row.tool_name.as_deref(), Some("request_user_input"));
}

#[test]
fn a_look_into_the_log_changes_no_file() {
    let body = approval("call-1", "turn-1", "approved");
    let home = log(&[(1_800_000_001, 0, SESSION, &body)]);
    let files = || {
        let mut files: Vec<_> = fs::read_dir(home.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| !path.to_string_lossy().ends_with("-shm"))
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    };
    let before = files();
    assert_eq!(mode_after(home.path()), "tool_running");
    assert_eq!(files(), before);
}

#[test]
fn a_look_needs_only_the_rows_of_its_session() {
    let home = log(&[]);
    let plan: String = home
        .writer
        .query_row(
            &format!("EXPLAIN QUERY PLAN {}", sidepulse::codex_log::QUERY),
            params![SESSION, 0],
            |row| row.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("SEARCH logs USING INDEX idx_logs_thread_id_ts"),
        "{plan}"
    );
}

#[test]
fn clients_are_answered_while_the_log_hangs() {
    let home = tempfile::tempdir().unwrap();
    let hanging = home.path().join("logs_9.sqlite");
    mkfifo(&hanging, Mode::S_IRWXU).unwrap();
    fs::write(home.path().join("logs_9.sqlite-shm"), "").unwrap();
    let outputs = outputs(RecordedLeds::default());
    let (service, signals) = Service::new("observer-1", Arc::clone(&outputs));
    for (event, call) in [("PreToolUse", Some("call-1")), ("PermissionRequest", None)] {
        let answer = service.answer(hook(event, call, "Bash").to_string().as_bytes());
        assert_eq!(answer["ok"], true);
    }
    let rounds = Arc::new(AtomicUsize::new(0));
    let runner = {
        let (service, rounds, home) = (
            Arc::clone(&service),
            Arc::clone(&rounds),
            home.path().to_owned(),
        );
        thread::spawn(move || {
            let mac = rehearsal::mac(Box::<QuietSensors>::default());
            let mut runtime = Runtime::new(outputs, mac, StartGrace::LikePython);
            service.act(&mut runtime, &signals, &home, || {
                match rounds.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(()),
                    _ => Err(io::ErrorKind::Interrupted.into()),
                }
            })
        })
    };
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(rounds.load(Ordering::SeqCst), 1);
    let asked = Instant::now();
    let answer = service.answer(br#"{"v":1,"type":"get_state"}"#);
    assert_eq!(answer["snapshot"]["aggregate"]["mode"], "waiting_for_input");
    assert!(asked.elapsed() < Duration::from_millis(200));
    fs::write(&hanging, "").unwrap();
    assert!(runner.join().unwrap().is_err());
}
