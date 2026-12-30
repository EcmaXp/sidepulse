mod common;

use common::{RecordedLeds, outputs};
use serde_json::json;
use sidepulse::service::Service;

struct Numbers(u64);

impl Numbers {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

fn damaged(body: &[u8], numbers: &mut Numbers) -> Vec<u8> {
    let mut body = body.to_vec();
    for _ in 0..=numbers.below(4) {
        let at = numbers.below(body.len());
        match numbers.below(4) {
            0 => body[at] = numbers.below(256) as u8,
            1 => body.truncate(at.max(1)),
            2 => {
                body.remove(at);
                body.push(b'}');
            }
            _ => body.insert(at, b"{}[]\",:0-e\\"[numbers.below(11)]),
        }
    }
    body
}

#[test]
fn damaged_requests_are_always_answered() {
    let (service, _signals) = Service::new("observer-1", outputs(RecordedLeds::default()));
    let bodies = [
        json!({
            "v": 1, "type": "program_status", "scope": "s", "request_id": "r",
            "status": {"state": "blocked", "kind": "question", "id": "a/b", "progress": 5, "msg": "질문"},
            "context": {"provider": "codex", "session_id": "s", "event_name": "PreToolUse", "cwd": "/w/a"},
            "_tool_wait": {"call": "c", "seconds": 1, "message": "m"},
            "_question_guard": {"tool": "t"}, "_codex_command": {"turn": "t", "command": "c", "call": "c"},
        }),
        json!({"v": 1, "type": "get_state"}),
        json!({"v": 1, "type": "write_led", "program": "off", "target": "t", "hold_seconds": 1e3}),
        json!({"v": 1, "type": "output_control", "pause_seconds": 0.5, "enabled": true}),
    ]
    .map(|body| body.to_string().into_bytes());
    let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
    for round in 0..20_000 {
        let body = damaged(&bodies[round % bodies.len()], &mut numbers);
        let answer = service.answer(&body);
        assert!(
            answer["ok"].is_boolean(),
            "{}",
            String::from_utf8_lossy(&body)
        );
        assert_eq!(answer["ok"] == false, answer["error"].is_string());
    }
}
