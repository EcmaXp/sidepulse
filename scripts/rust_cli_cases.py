"""Command line cases for the Rust crates: status tables, OSC 7501 lines, and agent configurations."""

from __future__ import annotations

import base64
import json
import os
import random
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest import mock

from sidepulse import cli, providers
from sidepulse.collector import MonitorSnapshot
from sidepulse.models import AgentMode, AgentStatus, AggregateStatus
from sidepulse.osc7501 import parse_osc7501
from sidepulse.program_status import StatusError

HOME = "{home}"
NOW = datetime(2027, 1, 4, 13, 0, 5, 250000, tzinfo=timezone.utc)
ESCAPE = chr(27)
BELL = chr(7)
NAMES = ("Claude", "Codex 0198f0aa", "A name that is much longer than its column", "한국어 이름", "", "x" * 22, "y" * 23)
TEXTS = (None, "", "Bash", "mcp__some_server__some_tool_with_a_long_name", "Ghostty", "한글")
FOLDERS = (None, "", "/repo/demo", "/a/very/long/path/that/does/not/fit/into/any/table/of/this/world/at/all", "/작업/폴더")


def agent_status(rng: random.Random, *, stale: bool) -> AgentStatus:
    age = rng.choice((-3, 0, 0.4, 59.9, 60, 61.5, 3599, 3600, 7325, 90061))
    return AgentStatus(
        provider=rng.choice(("claude", "codex", "antigravity", "a-long-provider")), agent_id=f"id-{rng.randrange(9)}",
        display_name=rng.choice(NAMES), mode=rng.choice(tuple(AgentMode)), updated_at=NOW - timedelta(seconds=age),
        event_name=rng.choice(("Stop", "PostToolUseFailureOfSomething", "PreToolUse")), session_id=rng.choice((None, "s-1")),
        cwd=rng.choice(FOLDERS), tool_name=rng.choice(TEXTS), message=rng.choice(TEXTS), origin=rng.choice(TEXTS), stale=stale,
        seq=rng.choice((None, 0, 7)), session_link=rng.choice((None, "x://y")), t3_link=rng.choice((None, "t3code://threads/a/b")),
    )


def view_case(seed: int) -> dict:
    rng = random.Random(seed)
    statuses = tuple(agent_status(rng, stale=False) for _ in range(rng.randrange(5)))
    stale = tuple(agent_status(rng, stale=True) for _ in range(rng.randrange(3)))
    representative = rng.choice((*statuses, None))
    aggregate = AggregateStatus(rng.choice(tuple(AgentMode)), len(statuses), len(stale), representative)
    snapshot = MonitorSnapshot(aggregate, statuses, stale, (), NOW)
    case = {"columns": rng.choice((1, 79, 80, 100, 120, 129, 135, 140, 141, 400)), "all": rng.random() < 0.5, "color": rng.random() < 0.5}
    with mock.patch.dict("os.environ", {"COLUMNS": str(case["columns"])}):
        view = cli.render_status_view(snapshot, include_stale=case["all"], color=case["color"])
    return case | {"snapshot": snapshot.to_dict(), "view": view}


def view_cases(count: int) -> list[dict]:
    with mock.patch.dict("os.environ", {"TZ": "UTC"}):
        time.tzset()
        cases = [view_case(seed) for seed in range(count)]
    time.tzset()
    return cases


def encoded(rng: random.Random, text: str) -> str:
    code = base64.b64encode(text.encode()).decode()
    return rng.choice((code, code, code.rstrip("="), code + "=", code[:-1], code[1:], code.replace("+", "-").replace("/", "_")))


def osc_pair(rng: random.Random) -> str:
    texts = ("Hello", "한글 메시지", "", "a\nb", "x" * 190, "x" * 193, "y" * 2045, "y" * 2049, "??>>", "ab", chr(0x85))
    values = {
        "state": ("idle", "working", "blocked", "done", "error", "clear", "other", "", "Working"),
        "id": ("a", "a/b/c", "a//b", "a/" * 8 + "a", "b" * 32, "b" * 33, "x y", "한", ""),
        "app": ("demo", "a" * 32, "a" * 33, "a/b", ""),
        "kind": ("permission", "question", "auth", "other"),
        "progress": ("0", "50", "100", "101", "007", "000", "0" * 40, "1000", "", "-1", "5.0", "٣"),
        "other": ("x", "a=b", "한"), "Key": ("x",), "k" * 16: ("x",), "k" * 17: ("x",), "": ("x",),
    }
    key = rng.choice(("state", "state", "msg", "title", *values))
    value = encoded(rng, rng.choice(texts)) if key in {"msg", "title"} else rng.choice(values[key])
    if rng.random() < 0.1:
        key, value = rng.choice(((f" {key}", f"{value} "), (f"\t{key}", value), (key, f"{value}*"), (key, f"{chr(0xA0)}{value}")))
    return f"{key}={value}" if rng.random() > 0.04 else rng.choice((key, "", "?", " ? "))


def osc_answer(line: str) -> dict:
    try:
        return {"line": line, "status": parse_osc7501(line)}
    except StatusError as error:
        return {"line": line, "error": str(error)}


def osc_case(seed: int) -> dict:
    rng = random.Random(seed)
    pairs = [osc_pair(rng) for _ in range(rng.randrange(1, 6))]
    if rng.random() < 0.7:
        pairs.insert(rng.randrange(len(pairs) + 1), f"state={rng.choice(('working', 'blocked', 'done'))}")
    start = f"{ESCAPE}]7501;" if rng.random() > 0.04 else rng.choice(("", f"{ESCAPE}]7502;", " "))
    end = rng.choice((f"{ESCAPE}\\", BELL, "", f"{BELL}\n", f"{ESCAPE}\\\r\n", "\n", "\r\n"))
    if rng.random() < 0.05:
        end = rng.choice(("\n\n", "\r", f"{BELL}{BELL}", f"{BELL}x", f"{ESCAPE}", " "))
    body = ":".join(pairs) if rng.random() > 0.03 else rng.choice(("?", " ? ", "?:state=done", " ?:x", ""))
    return osc_answer(f"{start}{body}{end}")


def osc_cases(count: int) -> list[dict]:
    start = f"{ESCAPE}]7501;state=done:other="
    longest = [osc_answer(start + "x" * (length - len(start))) for length in (4095, 4096, 4097)]
    return [osc_case(seed) for seed in range(count)] + longest


COMMANDS = (
    "'/x/python' '/y/hook_entry.py' --provider claude --log '{home}/logs/a b.jsonl' || true", "sidepulse hook-log --provider codex --log=~/l.jsonl",
    "/x/agent-monitor hook-log --provider cursor --log ~/c.jsonl", "cat >> /tmp/x.jsonl", "cat >>  '/tmp/q.jsonl'", 'cat >> "~/d.jsonl"', "echo hi", "",
    "sidepulse hook-log --log", "sidepulse hook-log --log 'broken", "python -m sidepulse.cursor_hook --log ~/cursor.jsonl", "x hook-log --log ~",
    "/x/sidepulse hook-log --provider antigravity --event Stop --log ~/ag.jsonl ; true", "'/x/python' /y/hook_entry.py --provider antigravity --event Stop --log /ag.jsonl ; true",
    "/x/sidepulse hook-log --provider antigravity --event Stop --log ~/ag.jsonl ; false",
)
ANTIGRAVITY = "/x/sidepulse hook-log --provider antigravity --event Stop --log ~/ag.jsonl ; true"
ANTIGRAVITY_COMMANDS = (
    ANTIGRAVITY, ANTIGRAVITY, ANTIGRAVITY.replace("/x/sidepulse hook-log", "'/x/python' '/y y/hook_entry.py'"), ANTIGRAVITY.replace("hook-log", "other"),
    ANTIGRAVITY.replace("antigravity", "claude"), ANTIGRAVITY.replace("--log", "--out"), ANTIGRAVITY.replace("; true", "; false"),
    ANTIGRAVITY.replace("; true", "&& true"), f"{ANTIGRAVITY} more", ANTIGRAVITY.replace("--event", "--name"),
)
EVENTS = ("SessionStart", "Stop", "PreToolUse", "PostToolUse", "PreInvocation", "sessionStart", "preToolUse", "stop", "user_prompt_submit", "Notification", "StopFailure", "Other")
PLUGINS = (
    "// SidePulse status for OpenCode.\n// Managed by SidePulse: `sidepulse setup` replaces this file and\n// more\n",
    "// SidePulse status for OpenCode. More\nother\n", "", "something\n",
)


def command_hook(rng: random.Random, commands: tuple[str, ...]) -> dict:
    return rng.choice(({"type": "command", "command": rng.choice(commands)},) * 6 + ({}, {"command": 5}))


def hook_lists(rng: random.Random, commands: tuple[str, ...] = COMMANDS, known: tuple[str, ...] = EVENTS) -> dict:
    def entry() -> dict:
        nested = {"matcher": "*", "hooks": [command_hook(rng, commands) for _ in range(rng.randrange(3))]}
        return rng.choice((nested, nested, nested, command_hook(rng, commands), command_hook(rng, commands), {}))

    events = rng.sample(known, rng.randrange(min(5, len(known) + 1)))
    return {event: [entry() for _ in range(rng.randrange(3))] if rng.random() > 0.05 else "text" for event in events}


def toml_text(rng: random.Random) -> str:
    lines = rng.choice(([], ["[features]", "hooks = true"], ["[features]", "  hooks = true  "], ["[features]", "hooks = false"], ["[other]", "hooks = true"]))
    for _ in range(rng.randrange(4)):
        lines += [f"[[hooks.{rng.choice(EVENTS)}]]", "[[hooks.x.hooks]]" if rng.random() < 0.1 else ""]
        event = lines[-2][8:-2]
        lines += [f"[[hooks.{event}.hooks]]", 'type = "command"', f"command = '''{rng.choice(COMMANDS)}'''"]
    if rng.random() < 0.3:
        lines.append(rng.choice(("broken = ", "[features", "x = 'open")))
    return "\n".join(lines) + "\n"


def config_files(rng: random.Random) -> dict[str, str]:
    grouped = {"sidepulse": hook_lists(rng, ANTIGRAVITY_COMMANDS, EVENTS[:5]) | rng.choice(({}, {}, {"enabled": True}, {"enabled": False}))}
    plugins = ".config/opencode/plugins"
    files = {
        ".codex/config.toml": toml_text(rng), ".claude/settings.json": json.dumps({"hooks": hook_lists(rng)}),
        ".grok/hooks/sidepulse.json": json.dumps({"hooks": hook_lists(rng)}), ".cursor/hooks.json": json.dumps({"version": 1, "hooks": hook_lists(rng, COMMANDS, EVENTS[5:8])}),
        ".junie/config.json": json.dumps({"hooks": hook_lists(rng)}), ".gemini/config/hooks.json": json.dumps(grouped),
        f"{plugins}/sidepulse.ts": rng.choice(PLUGINS), f"{plugins}/sidepulse.js": rng.choice(PLUGINS),
    }
    files = {name: text for name, text in files.items() if rng.random() < 0.75}
    for name in files:
        if name.endswith(".json") and rng.random() < 0.06:
            files[name] = rng.choice(("{broken", "", "{}", '{"hooks": {}}'))
    return files


def config_case(seed: int) -> dict:
    files = config_files(random.Random(seed))
    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder).resolve()
        for name, text in files.items():
            (home / name).parent.mkdir(parents=True, exist_ok=True)
            (home / name).write_text(text.replace(HOME, str(home)), encoding="utf-8")
        found = []
        with mock.patch.dict("os.environ", {"HOME": str(home)}):
            os.environ.pop("XDG_CONFIG_HOME", None)
            for name in ("codex", "claude", "grok", "cursor", "junie", "antigravity", "opencode"):
                config = getattr(providers, f"detect_{name}_config")().to_dict()
                config["hook_events"] = sorted(set(config["hook_events"]))
                config["log_paths"] = sorted(set(config["log_paths"]))
                found.append(config)
        return {"files": files, "configs": json.loads(json.dumps(found).replace(str(home), HOME))}


def config_cases(count: int) -> list[dict]:
    return [config_case(seed) for seed in range(count)]
