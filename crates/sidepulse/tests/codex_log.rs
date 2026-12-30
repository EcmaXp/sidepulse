use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sidepulse::codex_log::decisions;
use sidepulse_core::{Moment, ProgramState};
use tempfile::TempDir;

const AT: Moment = Moment {
    unix_ms: 1_800_000_000_500,
    monotonic: Duration::ZERO,
};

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

fn log(rows: &[(i64, i64, &str, &str)]) -> TempDir {
    let home = tempfile::tempdir().unwrap();
    let log = Connection::open(home.path().join("logs_2.sqlite")).unwrap();
    log.execute_batch(
        "CREATE TABLE logs (id INTEGER PRIMARY KEY, ts INTEGER, ts_nanos INTEGER, \
         thread_id TEXT, target TEXT, feedback_log_body TEXT)",
    )
    .unwrap();
    for (seconds, nanos, thread, body) in rows {
        log.execute(
            "INSERT INTO logs (ts, ts_nanos, thread_id, target, feedback_log_body) \
             VALUES (?1, ?2, ?3, 'codex_core::session::handlers', ?4)",
            params![seconds, nanos, thread, body],
        )
        .unwrap();
    }
    home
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
    let body = approval("call-1", "turn-1", "approved_for_session");
    let home = log(&[(1_800_000_000, 500_000_000, "thread", &body)]);
    assert_eq!(mode_after(home.path()), "tool_running");
    let body = approval("call-1", "turn-1", "denied");
    let home = log(&[(1_800_000_001, 0, "thread", &body)]);
    assert_eq!(mode_after(home.path()), "working");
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
    let home = log(&[]);
    let writer = Connection::open(home.path().join("logs_2.sqlite")).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0")
        .unwrap();
    writer
        .execute(
            "INSERT INTO logs (ts, ts_nanos, thread_id, target, feedback_log_body) \
             VALUES (1800000001, 0, 'thread', 'codex_core::session::handlers', ?1)",
            [approval("call-1", "turn-1", "approved")],
        )
        .unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(mode_after(home.path()), "tool_running");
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
