"""Menu bar cases for the Rust crates: the rows of the menu, and the state lines in the log.

The menu is built from real AppKit objects, which are never shown.
"""

from __future__ import annotations

import io
import json
import random
import tempfile
from contextlib import redirect_stdout
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from sidepulse import settings as settings_module
from sidepulse import status_bar
from sidepulse.collector import MonitorSnapshot
from sidepulse.device_writer import DeviceCandidate
from sidepulse.models import AgentMode, AgentStatus, AggregateStatus

HOME = "{home}"
NOW = datetime(2027, 1, 4, 13, 0, 5, 250000, tzinfo=timezone.utc)
ACTIONS = {
    "openSessionPrimary:": "open", "setDeviceDisplayAgent:": "agent", "setDeviceDisplayBattery:": "battery", "setDeviceDisplayCustom:": "custom",
    "setDeviceBrightness:": "brightness", "removeRememberedDevice:": "remove", "setSleepPreventionPolicy:": "policy", "openSettings:": "settings", "quit:": "quit",
}
SESSIONS = ("session-1", "session-1", "0198f0aa-1111-7222-8333-444455556666", "program:0123456789abcdef", "", None)
TITLES = ("demo: Fix the bug", "Fix the bug", "demo", "Demo", "other: Fix the bug (session-)", "Fix (0198f0aa)", "Fix (abc-123)", "Fix (short)", "Fix (no id here)", "a: b: c",
          "", "  spaces  ", "한국어: 제목", "x (12345678", "demo: ", "x_y-z")
ORIGINS = (None, "", "Claude CLI", "Codex in T3 Code", "T3 Code \N{MIDDLE DOT} x", "Herdr \N{MIDDLE DOT} server", "Herdr \N{MIDDLE DOT} other host", "VS Code")
MESSAGES = (None, "", "Which one?", "Allow   this\ncommand?", "word " * 40, "긴 문장, " * 30, "x" * 130)
FOLDERS = (f"{HOME}/work/demo", f"{HOME}/work/demo/sub", f"{HOME}/work/x-y z", "/repo/other", "/", "", None)
DEVICES = (
    ("/Volumes/SidePulsePro", "SidePulse Pro"), ("/Volumes/SidePulsePro 1", "SidePulse Pro"), ("/Volumes/PulseDot", "SidePulse Dot"), ("/Volumes/NO NAME", ""),
    ("/dev/sidepulse-usb/Dot-020-003", "SidePulse Dot"), ("/Volumes/PULSEDOT 2", ""), ("/dev/sidepulse-usb/Dot-020-004", ""), ("/Volumes/My SidePulse-Pro", ""),
)


def agent_status(rng: random.Random, *, stale: bool) -> AgentStatus:
    session = rng.choice(SESSIONS)
    agent = rng.choice(("claude:session:1", "claude:agent:2", "codex:session:3"))
    return AgentStatus(
        provider=rng.choice(("claude", "claude", "Claude", "codex", "grok")), agent_id=agent, display_name=rng.choice(TITLES), mode=rng.choice(tuple(AgentMode)),
        updated_at=NOW - timedelta(seconds=rng.choice((0, 1, 1, 60, 3599, 3600, 3601, 9000))),
        event_name=rng.choice(("Stop", "PreToolUse", "SessionEnd", "SessionClosed")), session_id=session, cwd=rng.choice(FOLDERS), tool_name=None,
        message=rng.choice(MESSAGES), origin=rng.choice(ORIGINS), stale=stale, session_link=rng.choice((None, "sidepulse://sessions?a", "sidepulse://sessions?b")),
        t3_link=rng.choice((None, None, "t3code://threads/a/b")),
    )


def settings_document(rng: random.Random) -> dict:
    devices = [
        {"id": rng.choice((root, "sidepulse:SPD-1")), "name": name or "Old", "path": root, "led_display": rng.choice(("agent", "battery", "custom")),
         "brightness": rng.choice((0, 1, 64, 127, 128, 200, 255))}
        for root, name in rng.sample(DEVICES, rng.randrange(4))
    ]
    values = {
        "devices": devices, "led_display": rng.choice(("agent", "battery")), "sleep_prevention_policy": rng.choice(("never", "agents", "always")),
        "agent_list": {"session_timeout_seconds": rng.choice((0, 3600, 7200)), "hide_sessions_on_exit": rng.random() < 0.5}, "virtual_status_device_enabled": True,
    }
    return {key: value for key, value in values.items() if key == "virtual_status_device_enabled" or rng.random() < 0.8}


def found_devices(rng: random.Random) -> list[dict]:
    return [
        {"root": root, "target": f"{root}/LEDS.LED", "reason": "contains LEDS.LED", "device_id": rng.choice((None, None, "sidepulse:SPD-1")), "model": model,
         "version": rng.choice(("1.1.17", "1.2.0")), "serial": "unassigned", "connection": "drive", "led_count": 2}
        for root, model in rng.sample(DEVICES, rng.randrange(4))
    ]


def represented(item: object) -> object:
    value = item.representedObject()
    return value.agent_id if isinstance(value, AgentStatus) else value


def rows_of(menu: object) -> list:
    rows = []
    for item in menu.itemArray():
        if item.isSeparatorItem():
            rows.append("separator")
            continue
        if item.view() is not None:
            slider = item.view().subviews()[0]
            rows.append({"slider": str(slider.identifier()), "value": slider.doubleValue()})
            continue
        action = ACTIONS[item.action()] if item.action() and item.action() != "submenuAction:" else None
        row = {"title": str(item.title()), "action": action, "object": represented(item) if action else None, "is_on": bool(item.state()),
               "tooltip": str(item.toolTip()) if item.toolTip() else None, "key": str(item.keyEquivalent()), "children": rows_of(item.submenu()) if item.submenu() else []}
        rows.append(row)
    return rows


def menu_case(seed: int, controller: object, home: Path) -> dict:
    rng = random.Random(seed)
    statuses = tuple(agent_status(rng, stale=False) for _ in range(rng.choice((0, 1, 3, 6, 14))))
    stale = tuple(agent_status(rng, stale=True) for _ in range(rng.choice((0, 1, 4))))
    in_home = [replace(status, cwd=status.cwd and status.cwd.replace(HOME, str(home))) for status in statuses]
    stale_in_home = [replace(status, cwd=status.cwd and status.cwd.replace(HOME, str(home))) for status in stale]
    snapshot = MonitorSnapshot(AggregateStatus(AgentMode.WORKING, len(statuses), len(stale)), statuses, stale, (), NOW)
    document, devices = settings_document(rng), found_devices(rng)
    path = home / "settings.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    controller.settings = settings_module.load_settings(path)
    candidates = [DeviceCandidate(**{**device, "root": Path(device["root"]), "target": Path(device["target"])}) for device in devices]
    controller.monitor = SimpleNamespace(devices=candidates, runtime={})
    ids = [device["device_id"] or device["root"] for device in devices] + [device["id"] for device in document.get("devices", ())]
    controller.device_errors = {device_id: rng.choice(("refused", "")) for device_id in ids if rng.random() < 0.4}
    controller.firmware_status = {
        Path(device["root"]): SimpleNamespace(device=SimpleNamespace(version=device["version"], board_revision=None), error=None, outdated=False, latest=None) for device in devices
    }
    menu = status_bar.build_menu(replace(snapshot, statuses=tuple(in_home), stale_statuses=tuple(stale_in_home)), status_bar.STATE_IDLE, controller)
    known = [{"id": device.device_id, "name": device.name, "path": device.path, "led_display": device.led_display, "brightness": device.brightness}
             for device in controller.settings.devices]
    rows = json.loads(json.dumps(rows_of(menu)).replace(str(home), HOME))
    return {"snapshot": snapshot.to_dict(), "settings": document, "devices": devices, "errors": controller.device_errors, "rows": rows[1:], "remembered": known}


def menu_cases(first: int, count: int) -> list[dict]:
    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder).resolve()
        for name in ("work/demo/.git", "work/demo/sub", "work/x-y z/.git"):
            (home / name).mkdir(parents=True)
        with (
            mock.patch.dict("os.environ", {"HOME": folder, "XDG_CONFIG_HOME": folder, "XDG_STATE_HOME": folder}),
            mock.patch.object(status_bar, "live_pane_identity", lambda _status: None),
            mock.patch.object(status_bar, "session_row_icon_for_status", lambda *_arguments, **_options: None),
            mock.patch.object(status_bar, "save_settings", lambda _settings: None),
            mock.patch.object(status_bar, "load_ios_links", lambda: ()),
        ):
            controller = status_bar.StatusBarController.alloc().init()
            return [menu_case(seed, controller, home) for seed in range(first, first + count)]


class Clock(datetime):
    moment = NOW

    @classmethod
    def now(cls, tz: timezone | None = None) -> datetime:
        return SimpleNamespace(astimezone=lambda: cls.moment)


def state_case(seed: int) -> dict:
    rng = random.Random(seed)
    offset = rng.choice((0, 540, -210, 345, -720))
    steps, output = [], io.StringIO()
    target = SimpleNamespace(current_state=status_bar.STATE_IDLE, device_errors={}, status_item=mock.Mock(), update_status_icon_animation=lambda: None)
    labels = []
    with mock.patch.object(status_bar, "datetime", Clock), redirect_stdout(output):
        for _ in range(rng.randrange(1, 12)):
            mode, seconds, has_failed = rng.choice(tuple(AgentMode)), rng.randrange(10**6), rng.random() < 0.3
            Clock.moment = (NOW + timedelta(seconds=seconds)).astimezone(timezone(timedelta(minutes=offset)))
            target.device_errors = {"x": "failed"} if has_failed else {}
            status_bar.StatusBarController.set_status(target, status_bar.state_for_mode(mode))
            labels.append(target.status_item.button().setToolTip_.call_args.args[0])
            steps.append({"mode": mode.value, "seconds": seconds, "has_failed": has_failed})
    return {"offset": offset, "steps": steps, "labels": labels, "output": output.getvalue()}


def state_cases(count: int) -> list[dict]:
    return [state_case(seed) for seed in range(count)]
