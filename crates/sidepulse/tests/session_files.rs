use std::fs;

use chrono::Utc;
use serde_json::{Value, json};
use sidepulse::session_files::SessionFiles;
use sidepulse_core::{HookEvent, SessionFacts, parse_hook_line};
use tempfile::tempdir;

const SESSION: &str = "0198f0aa-1111-7222-8333-444455556666";
const TAIL_BYTES: usize = 2 * 1024 * 1024;

fn stop_of(path: &str) -> HookEvent {
    let line = json!({"event": {"hook_event_name": "Stop", "session_id": SESSION, "turn_id": "t",
        "transcript_path": path}});
    parse_hook_line("codex", &line, Utc::now()).unwrap()
}

fn planned_turn() -> [Value; 2] {
    let plan = "<proposed_plan>\n1. Do it\n</proposed_plan>";
    [
        json!({"type": "turn_context", "payload": {"turn_id": "t", "collaboration_mode": {"mode": "plan"}}}),
        json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
            "phase": "final", "content": plan}}),
    ]
}

#[test]
fn only_the_end_of_a_long_codex_log_is_read() {
    let home = tempdir().unwrap();
    let path = home.path().join(format!("rollout-{SESSION}.jsonl"));
    let event = stop_of(path.to_str().unwrap());
    let facts = SessionFiles::new(home.path());
    let [context, message] = planned_turn();
    let old = json!({"type": "old", "payload": "x".repeat(TAIL_BYTES)});
    for (rows, is_pending) in [
        ([&old, &context, &message], true),
        ([&context, &old, &message], false),
    ] {
        fs::write(&path, rows.map(ToString::to_string).join("\n")).unwrap();
        assert_eq!(facts.is_plan_review_pending(&event), is_pending);
    }
}
