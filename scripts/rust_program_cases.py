"""Program status cases for the Rust crates: the inputs, and what Python answers."""

from __future__ import annotations

import json
import random
import socket
import sqlite3
import tempfile
import threading
import time
from collections.abc import Iterator
from contextlib import closing, contextmanager
from datetime import datetime
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from sidepulse import program_status
from sidepulse.program_presentation import ProgramMonitor
from sidepulse.program_status import ProgramState, StatusError, hook_scope, validate_update
from sidepulse.program_transport import ProgramServer
from sidepulse.service import SidePulseService

FIXTURE = Path(__file__).resolve().parents[1] / "tests/fixtures/program-updates.json"
PUBLISHER = "observer-1"
START_MS = 1_800_000_000_000
HERDR_SCOPES = ("herdr-" + "a" * 32 + "-" + "1" * 32, "herdr-" + "a" * 32 + "-" + "2" * 32)
SESSIONS = (("claude", "claude-1"), ("claude", "claude-2"), ("codex", "codex-1"), ("opencode", "open-1"))
T3_LINKS = ("t3code://threads/env/thread-1", "t3code://threads/env/thread%202")
STEP_MS = (0, 0, 1, 1000, 1000, 30_000, 600_000, 1_200_000, 1_200_001, 7_200_000)


def update_cases() -> list[dict]:
    fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
    base = fixture["cases"][0]["updates"][0][0]
    values = [update for case in fixture["cases"] for batch in case["updates"] for update in batch]
    values += [case["update"] for case in fixture.get("normalization", []) if "update" in case]
    values += [case.get("update", case) for case in fixture.get("invalid", [])]

    def changed(**fields: object) -> dict:
        return {**base, **fields}

    def status(**fields: object) -> dict:
        return changed(status={**base["status"], **fields})

    def context(**fields: object) -> dict:
        return changed(context=fields)

    values += [
        None, [], "text", {}, changed(v=True), changed(v=1.0), changed(v=2), changed(type="other"),
        changed(scope=""), changed(scope="x" * 128), changed(scope="x" * 129), changed(scope="가" * 43),
        changed(scope="line\nbreak"), changed(scope="c1\x85"), changed(scope=7), changed(publisher=None),
        changed(seq=0), changed(seq=1.0), changed(seq=True), changed(seq=2**53 - 1), changed(seq=2**53),
        changed(updated_at=-1), changed(updated_at=253402300799999), changed(updated_at=253402300800000),
        changed(status=None), changed(status={"state": "sleeping"}), changed(status={"state": 1}),
        status(id="a/b/c"), status(id="a//b"), status(id="/".join("a" * 8)), status(id="/".join("a" * 9)),
        status(id="x" * 33), status(id="ä"), status(app="with space"), status(app="x" * 33), status(app=None),
        status(msg="x" * 2048), status(msg="x" * 2049), status(msg="tab\t"), status(title="제" * 64),
        status(title="제" * 65), status(progress=100), status(progress=101), status(progress=-1),
        status(progress=1.0), status(progress=True), status(state="done", progress=5),
        status(state="blocked", kind="question"), status(state="blocked", kind="other"),
        status(state="blocked", kind=["question"]), status(state="working", kind="question"),
        context(), context(provider="claude", unknown=1), context(provider=1), context(cwd="/" + "x" * 4095),
        context(cwd="/" + "x" * 4096), context(title_source="x" * 17), context(t3_link=""),
        *(context(t3_link=link) for link in T3_LINKS),
        *(context(t3_link=f"t3code://threads/{path}") for path in
          ("a", "a/", "a/b/c", "./b", "a/..", "a/%2", "a/%zz", "a/%41", "a/b c")),
        changed(context=[]), changed(extra="x" * 65536), changed(extra={"b": 1, "a": [1.5, None]}),
    ]
    cases = []
    for value in values:
        try:
            cases.append({"value": value, "update": validate_update(value)})
        except StatusError as error:
            cases.append({"value": value, "error": str(error)})
    for case in cases:
        extra = case["value"].get("extra") if isinstance(case["value"], dict) else None
        if isinstance(extra, str):
            case["value"]["extra"] = {"repeat": extra[0], "times": len(extra)}
    return cases


CONTEXT = {
    "provider": (0.9, ("claude", "claude", "codex", "opencode", "claude-code", "")),
    "session_id": (0.9, ("claude-1", "claude-1", "codex-1", "open-1", "other", "")),
    "agent_id": (0.2, ("agent-abcdefgh", "agent-b")),
    "cwd": (0.5, ("/w/alpha", "/w/alpha", "/w/베타 앱/", "/", "relative/dir", "", "/w/../x/.", "/w/..")),
    "origin": (0.5, ("Claude CLI", "Rex", "")),
    "display_name": (0.5, ("Shown name", "")),
    "tool_name": (0.5, ("Bash", "AskUserQuestion", "Edit")),
    "mode": (0.5, ("working", "tool_running", "long_task_progress", "waiting_for_input")),
    "event_name": (0.9, ("SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest",
                         "Stop", "SessionEnd", "SessionClosed", "HerdrStatus", "HerdrStatus", "TerminalOSC")),
    "source_name": (0.3, ("host",)),
    "title": (0.5, ("Fix the tests", "alpha", "긴 제목 " * 20, "one,two;three " * 12, "")),
    "title_source": (0.5, ("prompt", "prompt", "session", "t3")),
    "t3_link": (0.1, T3_LINKS),
}
STATUS = {
    "state": (1, ("idle", "working", "working", "working", "blocked", "blocked", "done", "done", "error", "clear")),
    "id": (0.3, ("agents/1", "wait-1")),
    "msg": (0.4, ("질문입니다. 할까요?", "Working on it", "")),
    "title": (0.4, ("Status title", "")),
    "app": (0.4, ("claude-code", "codex", "claude")),
    "kind": (0.4, ("question", "question", "permission", "auth")),
    "progress": (0.2, (0, 55)),
}
REPORT = {
    "scope": (1, tuple(hook_scope(*session) for session in SESSIONS) * 3
              + HERDR_SCOPES + ("plain", "한글 scope/&?", 'quo"te\\scope', "opencode-open-1")),
    "unless_state": (0.1, ("done", "idle")),
    "unless_kind": (0.1, ("question", "permission", "other")),
    "_finished_tool": (0.15, ("call-1", "call-2", "", 0, ["x"], {})),
    "_tool_wait": (0.15, ({"call": "call-1", "seconds": 10, "message": "Is it open?"}, {"call": "", "seconds": 1})),
    "_question_guard": (0.1, ({"tool": "AskUserQuestion"}, {"tool": "AskUserQuestion", "release": True}, {}, None)),
    "_idle_resume": (0.15, (True, False)),
    "_hook_suppressed": (0.02, (True,)),
    "_hook_scope": (0.1, (hook_scope("claude", "claude-1"), hook_scope("codex", "codex-1"))),
    "seq": (0.04, (1, 2, None)),
    "_codex_command": (0.1, ({"turn": "t1", "command": "c1", "call": "call-1"},)),
}
CLAUDE_SCOPE = hook_scope("claude", "claude-1")
CLAUDE = {"provider": (1, ("claude",)), "session_id": (1, ("claude-1",))}
THEMES: tuple[tuple[dict, dict, dict], ...] = (
    ({}, {}, {}),
    (
        {
            "scope": (1, HERDR_SCOPES[:1] * 5 + HERDR_SCOPES[1:]), "_idle_resume": (0.2, (True,)),
            "_hook_scope": (0.3, (CLAUDE_SCOPE,)),
        },
        {"state": (1, ("working", "working", "done", "idle")), "title": (0, ("",)), "msg": (0.1, ("Hi",)),
         "app": (0.1, ("codex",)), "id": (0, ("",)), "kind": (0, ("",)), "progress": (0, (1,))},
        {"event_name": (1, ("HerdrStatus",) * 6 + ("TerminalOSC", "Stop", "SessionStart")),
         "provider": (0.8, ("claude",) * 5 + ("claude-code", "codex")), "session_id": (0.8, ("claude-1",) * 6 + ("other",)),
         "cwd": (0.6, ("/w/alpha", "/w/alpha", "/w/b")), "title": (0.3, ("One", "One", "Two")), "origin": (0.2, ("Rex",)),
         "t3_link": (0, T3_LINKS)},
    ),
    (
        {
            "scope": (1, (CLAUDE_SCOPE,)), "_finished_tool": (0.6, ("call-1", "call-1", "call-2", "", 0, 5, False, [], ["x"], {}, {"a": 1})),
            "_tool_wait": (0.6, ({"call": "call-1", "seconds": 10, "message": "Is it open?"},)),
        },
        {"state": (1, ("working", "working", "working", "done")), "kind": (0, ("",))},
        {**CLAUDE, "event_name": (1, ("PreToolUse", "PostToolUse"))},
    ),
    (
        {
            "scope": (1, (CLAUDE_SCOPE,)), "unless_kind": (0.1, ("question", "permission")),
            "_question_guard": (0.6, ({"tool": "AskUserQuestion"}, {"tool": "AskUserQuestion", "release": True},
                                      {"tool": "Bash"}, {"release": True}, {"tool": None}, {"tool": 5}, "text")),
        },
        {"state": (1, ("blocked", "blocked", "working", "done")), "kind": (0.9, ("question", "question", "permission"))},
        {**CLAUDE, "tool_name": (0.7, ("AskUserQuestion", "AskUserQuestion", "Bash")), "agent_id": (0.6, ("a", "b")),
         "event_name": (1, ("PreToolUse", "PostToolUse", "Stop"))},
    ),
    (
        {
            "scope": (1, (hook_scope("codex", "codex-1"),)),
            "_codex_command": (0.95, tuple(
                {"turn": turn, "command": command, "call": call}
                for turn, command, call in (
                    ("t1", "c1", "call-1"), ("t1", "c1", "call-1"), ("t1", "c1", "call-2"), ("t1", "c2", "call-3"),
                    ("t2", "c1", "call-4"), ("t1", "c1", None), ("", "c1", "call-1"), ("t1", "c1", ""),
                )
            )),
        },
        {"state": (1, ("blocked",)), "kind": (0.95, ("permission",) * 5 + ("question",)), "title": (0.5, ("Status title",))},
        {"provider": (1, ("codex",) * 9 + ("claude",)), "session_id": (0.95, ("codex-1",) * 5 + ("other",)),
         "event_name": (1, ("PreToolUse", "PreToolUse", "PostToolUse", "PermissionRequest", "PermissionRequest"))},
    ),
    (
        {"scope": (1, (CLAUDE_SCOPE, "t3-log-1", "t3-log-2"))},
        {"state": (1, ("working", "blocked", "done", "clear"))},
        {"provider": (0.95, ("claude",) * 5 + ("codex",)), "session_id": (0.7, ("claude-1", "claude-1", "other", "")),
         "t3_link": (0.5, T3_LINKS), "title_source": (0.8, ("t3", "session", "prompt")), "title": (0.8, ("One", "Two", "")),
         "origin": (0.6, ("Claude in T3 Code", "Claude CLI"))},
    ),
    (
        {"scope": (1, (CLAUDE_SCOPE,)), "_idle_resume": (0.4, (True,)), "unless_state": (0.3, ("done",))},
        {"state": (1, ("idle", "idle", "idle", "done", "done", "working", "clear")), "app": (0.5, ("claude-code",))},
        {**CLAUDE, "event_name": (1, ("SessionStart", "SessionStart", "SessionEnd", "SessionEnd", "Stop", "SessionClosed"))},
    ),
)


def drawn(rng: random.Random, options: dict, changed: dict) -> dict:
    options = {**options, **changed}
    return {key: rng.choice(values) for key, (chance, values) in options.items() if rng.random() < chance}


def random_report(rng: random.Random, step: int, theme: tuple[dict, dict, dict]) -> object:
    report, status, context = theme
    value = {"v": 1, "type": "program_status", **drawn(rng, REPORT, report), "status": drawn(rng, STATUS, status)}
    if rng.random() < 0.95:
        value["context"] = drawn(rng, CONTEXT, context)
    if rng.random() < 0.3:
        value["request_id"] = rng.choice((f"request-{step}", f"request-{step - 1}"))
    if rng.random() < 0.02:
        value[rng.choice(("type", "scope", "status", "context", "request_id"))] = rng.choice((None, 5, "", [], {}))
    return value


class Recorder:
    def __init__(self) -> None:
        self.unix_ms = START_MS
        self.monotonic = 100.0

    @contextmanager
    def clocks(self) -> Iterator[None]:
        recorder = self

        class Clock(datetime):
            @classmethod
            def now(cls, tz=None):
                return cls.fromtimestamp(recorder.unix_ms / 1000, tz)

        clock = SimpleNamespace(monotonic=lambda: self.monotonic, time_ns=time.time_ns)
        with (
            mock.patch.object(program_status, "datetime", Clock),
            mock.patch("datetime.datetime", Clock),
            mock.patch.object(program_status, "time", clock),
        ):
            yield

    def decide(self, state: ProgramState, decision: str) -> list[dict]:
        pending = [
            dict(zip(("session", "turn", "call"), row["_codex_approval"], strict=True), scope=row["scope"], seq=row["seq"])
            for row in state._sessions.values() if "_codex_approval" in row
        ]
        with tempfile.TemporaryDirectory() as home, closing(sqlite3.connect(Path(home) / "logs_1.sqlite")) as log:
            log.execute("CREATE TABLE logs (id INTEGER PRIMARY KEY, ts, ts_nanos, thread_id, target, feedback_log_body)")
            for row in pending:
                body = f'op=ExecApproval {{ id: "{row["call"]}", turn_id: Some("{row["turn"]}"), decision: {decision} }}'
                log.execute(
                    "INSERT INTO logs (ts, ts_nanos, thread_id, target, feedback_log_body) VALUES (?, ?, ?, ?, ?)",
                    (self.unix_ms // 1000 + 1, 0, row["session"], "codex_core::session::handlers", body),
                )
            log.commit()
            state.codex_approvals.home = Path(home)
            state.codex_approvals.poll(state)
        return pending

    def record(self, reports: list[tuple[int, object]], snapshots: set[int]) -> dict:
        state = ProgramState(publisher=PUBLISHER)
        steps = []
        for index, (passed_ms, report) in enumerate(reports):
            self.unix_ms += passed_ms
            self.monotonic += passed_ms / 1000
            step = {"passed_ms": passed_ms}
            if report == "check_waits":
                state.check_tool_waits()
            elif isinstance(report, tuple):
                step["decision"] = report[1]
                step["pending"] = self.decide(state, report[1])
            else:
                step["report"] = report
                try:
                    step["answer"] = state.submit(report)
                except StatusError as error:
                    step["error"] = str(error)
            if index in snapshots:
                step["snapshot"] = ProgramMonitor(state).snapshot().to_dict()
            steps.append(step)
        return {"publisher": PUBLISHER, "start_ms": START_MS, "steps": steps}


def crowded_reports() -> list[tuple[int, object]]:
    def report(number: int, **fields: object) -> dict:
        return {"v": 1, "type": "program_status", "scope": f"scope-{number:03}", "status": {"state": "working"}, **fields}

    reports = [(1, report(number, request_id=f"request-{number}")) for number in range(140)]
    reports += [(1, report(number, request_id=f"request-{number}")) for number in (76, 75, 139)]
    reports += [(1, report(20)), (1, report(139, _hook_suppressed=True)), (1, report(139))]
    reports += [(1, report(number, status={"state": "working", "app": "codex", "title": "Named"})) for number in range(90, 95)]
    ended = {"status": {"state": "clear"}, "context": {"event_name": "SessionClosed", "title": "Closed"}}
    return reports + [(1, report(number, **ended)) for number in range(80, 95)]


def sequence_cases(count: int, length: int = 24) -> list[dict]:
    cases = []
    for seed in range(count):
        rng = random.Random(seed)
        theme = THEMES[seed % len(THEMES)]
        reports: list[tuple[int, object]] = []
        for step in range(length):
            action: object = random_report(rng, step, theme)
            if rng.random() < 0.25:
                action = rng.choice(("check_waits", ("decide", "approved"), ("decide", "denied")))
            reports.append((rng.choice(STEP_MS), action))
        recorder = Recorder()
        with recorder.clocks():
            cases.append(recorder.record(reports, set(range(7, length, 8))))
    recorder = Recorder()
    crowd = crowded_reports()
    with recorder.clocks():
        cases.append(recorder.record(crowd, {len(crowd) - 1}))
    return cases


def hookd_report(**fields: object) -> dict:
    return {
        "v": 1, "type": "program_status", "scope": hook_scope("claude", "session-1"),
        "status": {"state": "working", "msg": "Run the tests", "title": "Fix the tests", "app": "claude-code"},
        "context": {
            "provider": "claude", "source_name": "host", "session_id": "session-1", "cwd": "/w/alpha",
            "origin": "Claude CLI", "display_name": "alpha: Fix the tests (session-)", "tool_name": "Bash",
            "mode": "tool_running", "event_name": "PreToolUse", "title": "Fix the tests", "title_source": "prompt",
        },
        "request_id": "request-1", **fields,
    }


def request_bodies() -> dict[str, bytes]:
    def body(value: object) -> bytes:
        return json.dumps(value, ensure_ascii=False).encode()

    def led(**fields: object) -> bytes:
        return body({"v": 1, "type": "write_led", "program": "0:#00E5FF 400ms ease\nrepeat\n",
                     "target": "/dev/sidepulse-usb/Dot-001-002", "hold_seconds": 0, **fields})

    padding = MAX - len(body(hookd_report(padding="")))
    return {
        "hookd reports a tool": body(hookd_report()),
        "hookd repeats the same request": body(hookd_report()),
        "hookd reuses a request id": body(hookd_report(status={"state": "done"})),
        "hookd reports a late notice": body(hookd_report(request_id="request-2", unless_state="done")),
        "statusline asks for the state": body({"v": 1, "type": "get_state"}),
        "statusline writes a program": led(),
        "a program without a target": led(target=""),
        "a program that is no text": led(program=5),
        "a hold that is too long": led(hold_seconds=3601),
        "a hold that is no number": led(hold_seconds="1"),
        "a write with another version": led(v=2),
        "a state request with another version": body({"v": 2, "type": "get_state"}),
        "a pause of the outputs": body({"v": 1, "type": "output_control", "pause_seconds": 2.5}),
        "a switch that is no boolean": body({"v": 1, "type": "output_control", "enabled": 1}),
        "keep awake that is no boolean": body({"v": 1, "type": "output_control", "keep_awake_enabled": None}),
        "an unknown type": body({"v": 1, "type": "reboot"}),
        "a list": b"[]",
        "nothing": b"",
        "half a report": body(hookd_report())[:200],
        "no JSON": b"hello",
        "bytes that are no text": b'{"v":1,"type":"\xff"}',
        "the largest request": body(hookd_report(request_id="request-3", padding="x" * padding)),
        "one byte too many": body(hookd_report(request_id="request-3", padding="x" * (padding + 1))),
    }


MAX = program_status.MAX_BYTES


def ask(path: Path, body: bytes) -> dict:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(5)
        client.connect(str(path))
        try:
            client.sendall(body)
            client.shutdown(socket.SHUT_WR)
        except OSError:
            pass
        reply = b"".join(iter(lambda: client.recv(65536), b""))
    return json.loads(reply)


def without_times(value: object) -> object:
    if isinstance(value, dict):
        return {key: without_times(item) for key, item in value.items()
                if key not in {"updated_at", "age_seconds", "collected_at"}}
    if isinstance(value, list):
        return [without_times(item) for item in value]
    return value


def socket_cases() -> list[dict]:
    service = SimpleNamespace(
        output_lock=threading.RLock(), outputs_enabled=True, keep_awake_enabled=True, output_errors={},
        last_program_by_target={}, ui_pause_until=0.0, manual_pause_until=0.0, battery_preview_until=0.0,
        runtime=SimpleNamespace(devices=[]),
    )
    handle = partial(SidePulseService.handle_command, service)

    def on_command(command: dict) -> dict:
        return {} if command["type"] == "output_info" else handle(command)

    cases = []
    with (
        tempfile.TemporaryDirectory() as folder,
        mock.patch("sidepulse.service.write_led_program", side_effect=lambda program, device_path: device_path),
    ):
        path = Path(folder) / "s.sock"
        server = ProgramServer(ProgramState(publisher=PUBLISHER), path, on_command=on_command)
        server.start()
        try:
            for name, body in request_bodies().items():
                answer = without_times(ask(path, body))
                cases.append({"name": name, "body": body.decode("latin-1"), "answer": answer})
        finally:
            server.stop()
    return cases
