"""Hook cases for the Rust crates: one agent event each, and what Python writes and reports.

Every case has a home folder of its own, and the report is caught instead of sent.
"""

from __future__ import annotations

import io
import json
import random
import tempfile
import uuid
from contextlib import redirect_stdout
from datetime import datetime, timezone
from pathlib import Path
from unittest import mock

from sidepulse import audit, hook, models, origin, program_adapter, program_transport
from sidepulse.origin import ProcessInfo

HOME = "{home}"
SESSION = "0198f0aa-1111-7222-8333-444455556666"
TURN = "0198f0aa-9999-7222-8333-444455556666"
ROLLOUT = f".codex/sessions/rollout-{SESSION}.jsonl"
PLAN = "Here it is.\n<proposed_plan>\n1. Do it\n</proposed_plan>"
FENCED_PLAN = "```\n<proposed_plan>\n1. Do it\n</proposed_plan>\n```"
EVENTS = {
    "claude": ("SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionRequest",
               "Notification", "PreCompact", "PostCompact", "SubagentStop", "Stop", "SessionEnd"),
    "codex": ("SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionRequest",
              "PreCompact", "SubagentStart", "SubagentStop", "Stop", "Interrupt", "PermissionDenied"),
    "grok": ("SessionStart", "user_prompt_submit", "pre_tool_use", "PostToolUse", "permission_denied", "StopFailure", "subagent_end",
             "Stop", "SessionEnd"),
    "junie": ("SessionStart", "UserPromptSubmit", "PreToolUse", "Stop", "StopFailure", "SessionEnd"),
    "cursor": ("sessionStart", "sessionEnd", "beforeSubmitPrompt", "preToolUse", "beforeShellExecution", "afterShellExecution",
               "afterFileEdit", "postToolUse", "postToolUseFailure", "stop", "other"),
    "antigravity": ("SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "Stop", "Other", None),
}
MESSAGES = (
    "Done.", "", "  ", "All tests pass.\nShould I commit this?", "What do you think?", "Which one: a or b?", "I did it. Want me to push?",
    "Anything else?", "Is it ok?", "Choose one:", "choose a color", "Please confirm the plan", "* Recap: which one?", "x\n\n※ recap: done",
    "이제 커밋할까요?", "커밋을 만들었을까요? 네.", "왜 그럴까요? 모릅니다.", "진행할까요? **", "더 필요한 것이 있나요?", "다른 도움이 필요하시면 말씀해 주세요",
    "질문입니다？", "`should i` run\nnothing", "```\nshould i run?\n```\nok", "<!-- sidepulse: ask -->", "<!-- agent-monitor status: done -->",
    "[sidepulse mode: Blocked]", "```\n<!-- sidepulse: ask -->\n```", "<!-- sidepulse: nonsense -->\n<!-- sidepulse: working -->",
    "turn completed", "Claude needs your permission to use Bash", "waiting for your input", "done", "exit code: 1", "a\x07b\tc\x85d",
    "word " * 90, "긴 문장 " * 90, PLAN, FENCED_PLAN,
)
PROMPTS = (
    "Fix the bug", "  ", "<task-notification>x", "## My request for Codex:\nmake it `fast` please", "Look at /Users/me/x.py and ~/a/b, then '~/my file' go",
    "# Title\n\n- item: value -", "```\ncode\n```", "<b>bold</b> text", "a" * 100, "one two three, four; " * 8, 'read "/tmp/a b" now', "한국어 요청입니다 " * 9,
    "This is an app-generated request for a suggested next user message. The user did not write this message.\nx",
    "Generate 0 to 3 hyperpersonalized suggestions for", 5, None,
)
TOOLS = ("Bash", "Read", "AskUserQuestion", "mcp__Claude_Browser__navigate", "functions.request_user_input", "request_user_input_async",
         "ask_question", "ask_permission", "", None, 7, "shell")
INPUTS = (
    {"command": "ls -la"}, {"command": ""}, {}, None, "text", {"url": "https://example.com/x"}, {"url": "HTTP://u:p@h:80"}, {"url": "file:///x"},
    {"url": "https://"}, {"questions": [{"question": "  Which\n one? "}]}, {"questions": [{}, {"header": "Head"}]}, {"questions": ["x", {"title": 5}]},
    {"b": [1, 2.5, True, None], "a": {"z": "한\"\\"}},
)
RESPONSES = (
    {"interrupted": True}, {"success": False}, {"exit_code": 1}, {"exit_code": 0}, {"exit_code": None}, {"exit_code": "0"}, "Exit code: 1\nx", "Traceback",
    "fine", {"accepted": True}, '{"accepted": true}', "{broken", None, [], {"stdout": "ok"},
)
ENVIRONMENTS = (
    {}, {}, {"TERM_PROGRAM": "ghostty"}, {"TERM_PROGRAM": "vscode"}, {"VSCODE_PID": "1"}, {"SIDEPULSE_AGENT_ORIGIN": " My  Tool! "},
    {"SIDEPULSE_AGENT_ORIGIN": "X", "SIDEPULSE_AGENT_ORIGIN_KIND": "kind"}, {"T3CODE_THREAD_ID": "thread 1/한"}, {"__CFBundleIdentifier": "com.t3tools.t3code"},
    {"__CFBundleIdentifier": "com.jetbrains.goland"}, {"__CFBundleIdentifier": "com.jetbrains.fleet"}, {"__CFBundleIdentifier": "com.google.android.studio"},
    {"TERMINAL_EMULATOR": "JetBrains-JediTerm"}, {"__CFBundleIdentifier": "com.anthropic.claudefordesktop"}, {"__CFBundleIdentifier": "com.openai.codex"},
    {"CLAUDE_CODE_ENTRYPOINT": "cli"}, {"SIDEPULSE_DISABLE_EVENT_SOCKET": "Yes"},
)
PROCESSES = (
    (), (), (("/bin/zsh", "/bin/zsh -l"), ("/Users/me/.local/bin/claude", "claude --resume x")), (("codex", "/opt/codex exec"),),
    (("node", "node /x/junie-release-1/bin"),), (("/Applications/Cursor.app/Contents/MacOS/Cursor", "Cursor Helper"),), (("python3", "'broken"),),
    (("sh", "sh -c x"), ("login", "login -fp me"), ("/Applications/GoLand.app/x", "goland")), (("junie", "junie"),), (("grok", "grok"),),
)
FILES = {
    "work/demo/.git/HEAD": "ref",
    "work/demo/sub/x": "",
    ".codex/session_index.jsonl": "\n".join(json.dumps(row) for row in (
        {"id": "s-1", "thread_name": "Old"}, {"id": "s-1", "thread_name": "  A long thread name " + "x y " * 30}, {"id": "s-2"}, [1])) + "\n{broken\n",
    ".junie/sessions/index.jsonl": json.dumps({"sessionId": "s-1", "taskName": " Task ", "projectDir": "/repo/junie"}) + "\n",
    ".t3/userdata/environment-id": " env 1\n",
    ".grok/hooks/sidepulse.json": json.dumps({"hooks": {"Stop": [{"hooks": [{"command": "x hook-log --log '~/logs/my grok.jsonl' ; true"}]}]}}),
    "memory.jsonl": json.dumps({"type": "session_meta", "payload": {"id": "s-1", "source": {"subagent": "memory_consolidation"}}}) + "\n",
}


class FixedTime(datetime):
    @classmethod
    def now(cls, tz: timezone | None = None) -> datetime:
        return datetime(2027, 1, 4, 13, 0, 5, 250000, tzinfo=tz or timezone.utc)


def rollout(rng: random.Random) -> str:
    rows = [{"type": "turn_context", "payload": {"turn_id": rng.choice((TURN, TURN, "x")),
                                                 "collaboration_mode": rng.choice(({"mode": "plan"}, {"mode": "plan"}, {"mode": "default"}, None))}}]
    for _ in range(rng.randrange(4)):
        rows.append(rng.choice((
            {"type": "response_item", "payload": {"type": "message", "role": "assistant", "phase": "final_answer",
                                                  "content": rng.choice(([{"text": PLAN}], PLAN, [{"text": "no"}, 5], None))}},
            {"type": "response_item", "payload": {"type": "message", "role": "assistant", "phase": "final", "content": [{"text": PLAN}],
                                                  "internal_chat_message_metadata_passthrough": {"turn_id": rng.choice((TURN, "x"))}}},
            {"type": "response_item", "payload": {"type": "message", "role": "user", "content": "x"}},
            {"type": "event_msg", "payload": {"type": "turn_aborted"}}, {"type": "event_msg", "payload": 3},
        )))
    return "\n".join(json.dumps(row) for row in rows)


def common_payload(rng: random.Random, provider: str, event: str) -> dict:
    payload = {"hook_event_name": event, "session_id": rng.choice(("s-1", "s-2", SESSION, SESSION, "", None, 12)),
               "cwd": rng.choice((f"{HOME}/work/demo", f"{HOME}/work/demo/sub", "/repo/some-project", "", None))}
    optional = {
        "message": rng.choice(MESSAGES), "last_assistant_message": rng.choice(MESSAGES), "prompt": rng.choice(PROMPTS), "tool_name": rng.choice(TOOLS),
        "tool_input": rng.choice(INPUTS), "tool_response": rng.choice(RESPONSES), "tool_use_id": rng.choice(("call-1", "", None, 5)),
        "agent_id": rng.choice(("agent-123456789", "", None)), "turn_id": rng.choice((TURN, "t", None)),
        "transcript_path": rng.choice((f"{HOME}/{ROLLOUT}", f"{HOME}/{ROLLOUT}", f"{HOME}/memory.jsonl", f"{HOME}/none", "relative", None)),
        "notification_type": rng.choice(("idle_prompt", "permission_prompt", "", None)), "source": rng.choice(("resume", "startup", "codex-transcripts")),
        "sidepulse_status": rng.choice(("ask", "Tool Running", "done!", "nonsense", 3)), "agent_origin": rng.choice(("Given  Origin", "", None)),
        "sidepulse_origin": rng.choice(({"label": "L"}, "S", {}, 4)), "t3_link": rng.choice(("t3code://threads/a/b", "t3code://threads/../b", 3)),
        "project_path": rng.choice((f"{HOME}/work/demo", "/repo/p", "")), "error_details": "broke",
        "logged_at": rng.choice(("2027-01-04T12:00:00Z", "2027-01-04T21:00:00.5+09:00", "2027-01-04 12:00:00", "2027-01-04", "x", "", 5)),
        "timestamp": "2027-01-04T11:00:00+00:00",
        "event": rng.choice(({"hook_event_name": "Stop"}, "text")),
    }
    chances = {"sidepulse_status": 0.08, "agent_origin": 0.1, "sidepulse_origin": 0.05, "t3_link": 0.1, "event": 0.02, "timestamp": 0.1, "logged_at": 0.25}
    payload |= {key: value for key, value in optional.items() if rng.random() < chances.get(key, 0.45)}
    if provider == "codex" and rng.random() < 0.4:
        payload |= {"tool_name": "Bash", "turn_id": rng.choice((TURN, "t")), "tool_use_id": rng.choice(("call-1", None)),
                    "tool_input": {"command": rng.choice(("ls", "echo 'a b'", "긴 명령 " * 9))}}
    if provider == "grok" or rng.random() < 0.05:
        names = {"hook_event_name": "hookEventName", "session_id": "sessionId", "cwd": "workspaceRoot", "tool_name": "toolName", "tool_input": "toolInput",
                 "last_assistant_message": "lastAssistantMessage", "transcript_path": "transcriptPath", "tool_response": "toolResponse", "agent_id": "agentId"}
        payload = {names.get(key, key) if rng.random() < 0.8 else key: value for key, value in payload.items()}
    return payload


def cursor_payload(rng: random.Random) -> dict:
    values = {
        "conversation_id": rng.choice(("s-1", "", None, 4)), "conversationId": "s-2", "workspace_roots": rng.choice(([f"{HOME}/work/demo"], [], "x", [5])),
        "workspace_root": "/repo/c", "prompt": rng.choice(PROMPTS), "tool_name": rng.choice(TOOLS), "tool_input": rng.choice(INPUTS), "command": "ls",
        "status": rng.choice(("completed", "error", None, 3)), "exit_code": rng.choice((0, 1, None)), "error_message": rng.choice(("bad", "", None)),
    }
    return {key: value for key, value in values.items() if rng.random() < 0.6}


def antigravity_payload(rng: random.Random) -> dict:
    values = {
        "conversationId": rng.choice(("s-1", "s-1", "s-1", " ", 4)), "transcriptPath": rng.choice(("/x/antigravity/brain/1", "C:\\antigravity-cli\\brain\\1", "/y", 5)),
        "workspacePaths": rng.choice((["/repo/a"], [], [3], "x")), "lastUserInput": rng.choice(PROMPTS), "error": rng.choice(("bad", "", None)),
        "toolCall": rng.choice(({"name": "ask_question", "args": {"questions": [{"question": "Q?"}]}}, {"name": "ask_permission"}, {"name": "run"}, {}, "x")),
        "terminationReason": rng.choice(("error", "max_steps_exceeded", "done")), "fullyIdle": rng.choice((True, False)),
    }
    return {key: value for key, value in values.items() if key == "conversationId" or rng.random() < 0.6}


def payload_text(rng: random.Random, provider: str, event: str | None) -> str:
    if rng.random() < 0.06:
        return rng.choice(("", "{", "[]", "[1]", "null", "3", '"x"', '{"hook_event_name": "Stop"', "{}", " {} "))
    if provider == "cursor" and event:
        payload = cursor_payload(rng)
    elif provider == "antigravity":
        payload = antigravity_payload(rng)
    else:
        payload = common_payload(rng, provider, event or "Stop")
    return json.dumps(payload, ensure_ascii=rng.random() < 0.5)


def hook_case(seed: int) -> dict:
    rng = random.Random(seed)
    provider = rng.choice(tuple(EVENTS))
    event = rng.choice(EVENTS[provider])
    if provider == "cursor" and rng.random() < 0.05:
        event = None
    files = {name: text for name, text in FILES.items() if name.startswith("work/") or rng.random() < 0.7}
    files[ROLLOUT] = rollout(rng)
    if provider == "junie" and rng.random() < 0.6:
        rows = ({"session_id": "j-1", "cwd": "/repo/one", "sidepulse_junie_process_id": 100}, {"session_id": "j-2", "project_path": "/repo/two"}, {"cwd": "x"}, 3)
        files["logs/junie.jsonl"] = "".join(json.dumps(row) + "\n" for row in rows)
    processes = [{"pid": 100 + index, "ppid": 101 + index, "comm": comm, "command": command}
                 for index, (comm, command) in enumerate(rng.choice(PROCESSES))]
    case = {"provider": provider, "event": event if provider in {"cursor", "antigravity"} else None,
            "input": payload_text(rng, provider, event), "env": rng.choice(ENVIRONMENTS), "processes": processes, "files": files}
    return case | answered(case)


def without_home(value: object, home: str) -> object:
    return json.loads(json.dumps(value).replace(home, HOME))


def rows_of(home: Path, known: set[Path]) -> dict:
    rows = {}
    for path in sorted(home.rglob("*.jsonl")):
        lines = path.read_text(encoding="utf-8").removesuffix("\n").split("\n")
        if path in known:
            lines = lines[4:]
        if any(lines) and (path not in known or path.parent.name == "logs"):
            rows[str(path.relative_to(home))] = [json.loads(line) for line in lines]
    return rows


def answered(case: dict) -> dict:
    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder)
        for name, text in case["files"].items():
            (home / name).parent.mkdir(parents=True, exist_ok=True)
            (home / name).write_text(text, encoding="utf-8")
        known = {home / name for name in case["files"]}
        reports: list[dict] = []
        output = io.StringIO()
        ancestry = tuple(ProcessInfo(**process) for process in case["processes"])
        environment = {"HOME": folder, **case["env"]}
        with (
            mock.patch.dict("os.environ", environment, clear=True),
            mock.patch.object(hook.sys, "stdin", io.StringIO(case["input"].replace(HOME, folder))),
            mock.patch.object(origin, "process_ancestry", lambda _pid, **_options: ancestry),
            mock.patch.object(program_transport, "submit_status", lambda report, **_options: reports.append(report)),
            mock.patch.object(program_adapter.socket, "gethostname", lambda: "host"),
            mock.patch.object(program_adapter.uuid, "uuid4", lambda: uuid.UUID(int=7)),
            mock.patch.object(hook, "datetime", FixedTime),
            mock.patch.object(audit, "datetime", FixedTime),
            mock.patch.object(models, "datetime", FixedTime),
            redirect_stdout(output),
        ):
            code = hook.hook_log_main(case["provider"], home / f"logs/{case['provider']}.jsonl", event=case["event"])
        assert code == 0
        return {"output": output.getvalue(), "rows": without_home(rows_of(home, known), folder), "reports": without_home(reports, folder)}


QUESTIONS = (
    "Anything else you want?", "All good?", "Which ones", "Which one?", "What now?", "Where to?", "When?", "Who is it?", "Why not?", "How so?", "Can you look?",
    "Could you look?", "Need me to go on", "Should we go on", "Do you want me to go on", "Please choose", "Done! Should I push it", "Done, should i push it",
    "* Cogitated for 5s\nWhich one?", "recap: should i", "Should I?\n" + "line\n" * 7, "Should I?\n" + "line\n" * 8, "Which:", "Is it?", "커밋을 했을까요?",
    "커밋을 만들까요? 네.", "왜 멈출까요? 모릅니다.", "추가로 궁금한 점이 있으신가요?", "끝났습니다. 더 도와드릴 일이 있을까요?", "맞습니까?", "Ist das gut?", "~맞나요?~",
)
WORDS = ("ask", "question", "waiting", "Waiting for Input", "input", "blocked", "error", "blocked/error", "working", "tool running", "progress",
         "long-task-progress", "done", "complete", "completed", "idle", "ready", "Idle / Ready", "", "none")
NOTIFICATIONS = (
    ("idle_prompt", "done"), ("idle_prompt", "Complete"), ("idle_prompt", "completed "), ("idle_prompt", "hello"), ("other", "done"), ("other", "Task complete."),
    ("permission_prompt", "x"), ("", "It needs your input"), ("", "needs input"), ("", "waiting for input"), ("", "Approval"), ("", "confirm it"), (None, "Work completed"),
)
PAGES = ("https://example.com", "http://u@h", "HTTPS://[::1]:80/x", "https://[]", "https://:80", "https://?x", "ftp://h", "example.com", " https://h ", "https://u@", 5)
TURNS = (
    [], [PLAN], [[{"text": PLAN}]], [[{"text": "Here"}, 5, {"text": "<proposed_plan>\nx\n</proposed_plan>"}]], [FENCED_PLAN], [5], ["<proposed_plan>\n \n</proposed_plan>"],
    ["~~~~\n~~~\n~~~~\n" + PLAN], ["~~~~\n~~~\n" + PLAN],
)


def rollout_row(kind: str, **payload: object) -> dict:
    return {"type": kind, "payload": payload}


def turn_rows(contents: list, *, mode: str = "plan", turn: str = TURN, **fields: object) -> list[dict]:
    message = {"type": "message", "role": "assistant", "phase": "final_answer"} | fields
    context = rollout_row("turn_context", turn_id=turn, collaboration_mode={"mode": mode})
    return [context, *(rollout_row("response_item", **(message | {"content": content})) for content in contents)]


def rollouts() -> list[list[dict]]:
    planned = turn_rows([PLAN])
    other = {"internal_chat_message_metadata_passthrough": {"turn_id": "x"}}
    same = {"internal_chat_message_metadata_passthrough": {"turn_id": TURN}}
    return [
        *(turn_rows(contents) for contents in TURNS), turn_rows([PLAN], mode="default"), turn_rows([PLAN], turn="x"), turn_rows([PLAN], phase="final"),
        turn_rows([PLAN], phase="draft"), turn_rows([PLAN], role="user"), turn_rows([PLAN], role="tool"), turn_rows([PLAN], **other), turn_rows([PLAN], **same),
        turn_rows([PLAN], type="reasoning"), [*planned, rollout_row("event_msg", type="turn_aborted")], [*planned, rollout_row("event_msg", type="task_aborted")],
        [*planned, rollout_row("event_msg", type="other")], [*planned, rollout_row("response_item", type="message", role="user", content="x")],
        [*planned, *turn_rows([], turn="x")], [*planned, {"type": "event_msg", "payload": 3}], [planned[0], rollout_row("other", **planned[1]["payload"])],
        [*planned, *turn_rows(["no plan"])],
    ]


def plain_case(provider: str, name: str, *, env: dict | None = None, files: dict | None = None, **fields: object) -> dict:
    payload = {"hook_event_name": name, "session_id": SESSION, "cwd": "/repo/demo"} | fields
    case = {"provider": provider, "event": None, "input": json.dumps(payload, ensure_ascii=False), "env": env or {}, "processes": [], "files": files or {}}
    return case | answered(case)


def plan_cases() -> list[dict]:
    path = f"{HOME}/{ROLLOUT}"
    stop = {"turn_id": TURN, "transcript_path": path}
    texts = ["\n".join(json.dumps(row) for row in rows) for rows in rollouts()]
    cases = [plain_case("codex", "Stop", files={ROLLOUT: text}, **stop) for text in texts]
    cases += [plain_case("codex", "Stop", files={ROLLOUT: text}, last_assistant_message=PLAN, **stop) for text in texts[len(TURNS):]]
    files = {ROLLOUT: texts[0], f"x/{SESSION}.json": texts[1], "memory.jsonl": FILES["memory.jsonl"]}
    changes = (
        {"last_assistant_message": PLAN}, {"last_assistant_message": FENCED_PLAN}, {"last_assistant_message": "no"}, {"last_assistant_message": " "},
        {"last_assistant_message": PLAN, "agent_id": "a"}, {"last_assistant_message": PLAN, "transcript_path": f"{HOME}/x/{SESSION}.json"},
        {"last_assistant_message": PLAN, "session_id": SESSION[:-1]}, {"last_assistant_message": PLAN, "session_id": SESSION.replace("a", "g")},
        {"last_assistant_message": PLAN, "turn_id": None}, {"last_assistant_message": PLAN, "hook_event_name": "SubagentStop"},
    )
    cases += [plain_case("codex", "Stop", files=files, **(stop | change)) for change in changes]
    memory = {"transcript_path": f"{HOME}/memory.jsonl"}
    cases += [plain_case("codex", "Stop", files=files, session_id=session, **memory) for session in ("s-1", "s-2")]
    header = {"type": "session_meta", "payload": {"id": "s-1", "source": {"internal": "memory_consolidation"}}}
    headers = (header, header | {"type": "x"}, {"type": "session_meta", "payload": {"id": "s-1", "source": {"internal": "x"}}})
    return cases + [plain_case("codex", "Stop", files={"memory.jsonl": json.dumps(row)}, session_id="s-1", **memory) for row in headers]


def directed_cases() -> list[dict]:
    cases = [plain_case("claude", "Stop", last_assistant_message=text) for text in (*MESSAGES, *QUESTIONS)]
    cases += [plain_case("claude", "PreToolUse", tool_name="Bash", sidepulse_status=word) for word in WORDS]
    cases += [plain_case("claude", "Notification", notification_type=kind, message=text) for kind, text in NOTIFICATIONS]
    cases += [plain_case(provider, "UserPromptSubmit", prompt=prompt) for provider in ("claude", "codex") for prompt in PROMPTS]
    for tool in ("mcp__Claude_Browser__navigate", "mcp__Claude_Browser__preview_start", "Bash"):
        cases += [plain_case("claude", "PreToolUse", tool_name=tool, tool_use_id="c", tool_input={"url": page}) for page in PAGES[:4 if tool == "Bash" else None]]
    cases += [plain_case("claude", "PermissionRequest", tool_name="AskUserQuestion", tool_input=value, tool_use_id=call)
              for value in INPUTS for call in ("c", "", None)]
    for provider, tool in (("claude", "Bash"), ("codex", "request_user_input_async"), ("codex", "x.request_user_input"), ("claude", "request_user_input_async")):
        cases += [plain_case(provider, "PostToolUse", tool_name=tool, tool_use_id="c", tool_response=value) for value in RESPONSES]
        cases += [plain_case(provider, "PreToolUse", tool_name=tool, tool_use_id="c", agent_id="agent-1")]
    names = ("PostToolUseFailure", "PermissionDenied", "StopFailure", "PreCompact", "PostCompact", "SubagentStart", "SubagentStop", "SessionEnd", "Interrupt")
    cases += [plain_case(provider, name, tool_name="Bash", error_details="broke") for provider in ("claude", "codex", "grok") for name in names]
    cases += [plain_case(provider, "SessionStart", env=environment) for provider in ("claude", "codex", "grok") for environment in ENVIRONMENTS[2:]]
    commands = ({"command": "ls 'a b' 한"}, {"command": ""}, {"command": 5}, {"description": "x"}, "ls", None)
    cases += [plain_case("codex", "PermissionRequest", tool_name="Bash", turn_id=TURN, tool_input=value) for value in commands]
    identities = ({"tool_use_id": "c"}, {"tool_use_id": None}, {"tool_use_id": 5}, {"turn_id": ""}, {"turn_id": 7}, {"turn_id": None}, {"tool_name": "shell"})
    for provider, name in (("codex", "PreToolUse"), ("codex", "PostToolUse"), ("claude", "PreToolUse")):
        cases += [plain_case(provider, name, **({"tool_name": "Bash", "turn_id": TURN, "tool_input": {"command": "ls"}} | change)) for change in identities]
    return cases + plan_cases()


def hook_cases(count: int) -> list[dict]:
    return [hook_case(seed) for seed in range(count)] + directed_cases()
