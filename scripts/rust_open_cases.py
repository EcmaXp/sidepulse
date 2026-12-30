"""Session opening cases for the Rust crates: what a click on a session opens, with every program start caught."""

from __future__ import annotations

import json
import random
import shlex
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from sidepulse import claude_desktop, session_actions, status_bar
from sidepulse import settings as settings_module
from sidepulse.agent_terminal import AgentTerminal
from sidepulse.models import AgentMode, AgentStatus

HOME = "{home}"
PROVIDERS = ("claude", "Claude", "codex", "grok", "junie", "opencode", "antigravity", "cursor", "custom")
ORIGINS = (None, "", "Claude CLI", "Codex CLI", "Claude VS Code", "Codex App", "Claude App", "Antigravity CLI", "Antigravity App", "Codex in T3 Code", "T3 Code",
           "Claude in Cursor", "Windsurf", "Claude CLI in GoLand", "Codex CLI in Android Studio", "Junie JetBrains IDE", "Junie CLI in PyCharm", "Codex transcript",
           "Herdr \N{MIDDLE DOT} server", "Built with", "visual-studio-code")
SESSIONS = ("s-1", "0198f0aa-1111-7222-8333-444455556666", "it's $(touch x) `y`; \"z\" & 한", None, "")
FOLDERS = ("/repo/demo", "/repo/it's $(touch x) `y`", "/repo/two\nlines", "/-dash", None, "")
LINKS = (None, None, None, "t3code://threads/env/thread", "t3code://threads/../x", "https://example.com")
ACTIONS = ("t3code", "app", "terminal", "vscode", "jetbrains", "other", 5)
TERMINALS = (None, None, AgentTerminal("/dev/ttys005", "ghostty"), AgentTerminal("/dev/ttys006", None), AgentTerminal("/dev/ttys007", "terminal"))
DESKTOP = {
    "a/b/local_one.json": {"sessionId": "local_one", "cliSessionId": "s-1"}, "a/b/local_two.json": {"sessionId": "local_two", "cliSessionId": "other"},
    "a/c/local_twice.json": {"sessionId": "local_twice", "cliSessionId": "s-1"}, "a/c/local_wrong.json": {"sessionId": "x", "cliSessionId": "s-1"},
}


def preference_key(rng: random.Random) -> str:
    provider = rng.choice(PROVIDERS).lower()
    origin = settings_module.normalize_session_origin_key(rng.choice(ORIGINS) or "")
    return rng.choice((provider, f"origin:{provider}:{origin}", f"origin:{origin}", "t3code"))


def open_case(seed: int, folder: Path) -> dict:
    rng = random.Random(seed)
    status = AgentStatus(
        provider=rng.choice(PROVIDERS), agent_id="a", display_name="Demo", mode=AgentMode.WORKING, updated_at=datetime(2027, 1, 4, tzinfo=timezone.utc),
        event_name="Stop", session_id=rng.choice(SESSIONS), cwd=rng.choice(FOLDERS), origin=rng.choice(ORIGINS), t3_link=rng.choice(LINKS),
    )
    document = {"session_open_preferences": {preference_key(rng): rng.choice(ACTIONS) for _ in range(rng.randrange(4))}}
    if rng.random() < 0.4:
        document["grok_session_open_action"] = rng.choice(ACTIONS)
    facts = {"terminal": rng.choice(TERMINALS), "can_focus": rng.random() < 0.5, "has_vscode": rng.random() < 0.6, "has_ide": rng.random() < 0.6}
    home = folder / str(seed)
    files = {name: row for name, row in DESKTOP.items() if rng.random() < 0.4}
    for name, row in files.items():
        path = home / "Library/Application Support/Claude/claude-code-sessions" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(row), encoding="utf-8")
    path = folder / "settings.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    calls = []

    def resumed(command: str, **_options: object) -> None:
        words = shlex.split(command)
        calls.append({"folder": words[1].replace(str(home), HOME), "line": words[3:]})

    target = SimpleNamespace(
        settings=settings_module.load_settings(path), set_settings_message=lambda message: calls.append({"message": message}),
        antigravity_open_queue=SimpleNamespace(submit=lambda *_arguments: calls.append({"app": "com.google.antigravity"})), open_antigravity_conversation=None,
    )
    claude_desktop._session_ids.cache_clear()
    with (
        mock.patch.dict("os.environ", {"HOME": str(home)}),
        mock.patch.multiple(
            status_bar, live_pane_identity=lambda _status: None, open_url=lambda link: calls.append({"link": link}), open_terminal_command=resumed,
            claude_session_terminal=lambda session: facts["terminal"] if session else None, junie_session_terminal=lambda session: facts["terminal"] if session else None,
            focus_agent_terminal=lambda terminal, **_options: bool(terminal.app) and facts["can_focus"], antigravity_access_missing=lambda: False,
            subprocess=SimpleNamespace(Popen=lambda line: calls.append({"app": line[2]})),
        ),
        mock.patch.multiple(
            session_actions, vscode_url_available=lambda _link: facts["has_vscode"], jetbrains_launch_for_project=lambda _folder: None,
            installed_app_paths_for_bundle_id=lambda _bundle: ("/x",) if facts["has_ide"] else (), junie_session_project_dir=lambda _session: None,
        ),
    ):
        status_bar.StatusBarController.open_session(target, status, None, remember=False)
    row = status.to_dict(status.updated_at)
    terminal = facts["terminal"] and {"tty": facts["terminal"].tty, "app": facts["terminal"].app}
    return {"status": row, "settings": document, "facts": facts | {"terminal": terminal}, "desktop": files, "calls": calls}


def open_cases(first: int, count: int) -> list[dict]:
    with tempfile.TemporaryDirectory() as folder:
        return [open_case(seed, Path(folder).resolve()) for seed in range(first, first + count)]
