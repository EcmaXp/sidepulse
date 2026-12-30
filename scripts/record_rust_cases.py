"""Record what the Python program answers, as test cases for the Rust crates.

Run it with PYTHONPATH=src. With --check it writes nothing, names each file that
no longer matches, and exits with 1.
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from contextlib import chdir
from dataclasses import asdict
from itertools import product
from pathlib import Path

from sidepulse.battery import BatterySnapshot, program_for_battery
from sidepulse.led_status import program_for_agent_mode
from sidepulse.models import AgentMode
from rust_cli_cases import config_cases, osc_cases, view_cases
from rust_device_cases import discovery_cases, dot_cases, pro_cases, pro_status_cases, status_file_cases, temperature_cases
from rust_hook_cases import hook_cases
from rust_menu_cases import menu_cases, state_cases
from rust_open_cases import open_cases
from rust_program_cases import sequence_cases, socket_cases, update_cases
from rust_runtime_cases import service_cases, settings_cases
from sidepulse.origin import (
    ProcessInfo,
    explicit_origin_from_env,
    origin_from_environment,
    origin_from_processes,
)

CRATES = Path(__file__).resolve().parents[1] / "crates"
ORIGINS = CRATES / "sidepulse-core/resources/parity/python-origins.json"
LED_PROGRAMS = CRATES / "sidepulse-device/resources/parity/python-led-programs.json"
BATTERY_PROGRAMS = CRATES / "sidepulse-device/resources/parity/python-battery-programs.json"
PROGRAM_UPDATES = CRATES / "sidepulse-core/resources/parity/python-program-updates.json"
PROGRAM_SEQUENCES = CRATES / "sidepulse-core/resources/parity/python-program-sequences.json"
SOCKET_ANSWERS = CRATES / "sidepulse/resources/parity/python-socket-answers.json"
SETTINGS = CRATES / "sidepulse/resources/parity/python-settings.json"
SERVICE_STEPS = CRATES / "sidepulse/resources/parity/python-service-steps.json"
HOOKS = CRATES / "sidepulse/resources/parity/python-hooks.json"
STATUS_VIEWS = CRATES / "sidepulse/resources/parity/python-status-views.json"
OSC_LINES = CRATES / "sidepulse/resources/parity/python-osc-lines.json"
AGENT_CONFIGS = CRATES / "sidepulse/resources/parity/python-agent-configs.json"
MENUS = CRATES / "sidepulse/resources/parity/python-menus.json"
OPENINGS = CRATES / "sidepulse/resources/parity/python-openings.json"
MENU_STATES = CRATES / "sidepulse/resources/parity/python-menu-states.json"
DISCOVERIES = CRATES / "sidepulse/resources/parity/python-discoveries.json"
DOT_TRANSFERS = CRATES / "sidepulse-device/resources/parity/python-dot-transfers.json"
PRO_UPLOADS = CRATES / "sidepulse-device/resources/parity/python-pro-uploads.json"
PRO_STATUSES = CRATES / "sidepulse-device/resources/parity/python-pro-statuses.json"
STATUS_FILES = CRATES / "sidepulse-device/resources/parity/python-status-files.json"
TEMPERATURES = CRATES / "sidepulse-device/resources/parity/python-temperatures.json"
ANIMATIONS = Path(__file__).resolve().parents[1] / "src/sidepulse/resources/animations"
LED_COUNTS = (2, 8)
CUSTOM_PROGRAMS = (
    "off\\n#FF00FF",
    "brightness 100\n#FF00FF 200ms ease\nrepeat",
    "BRIGHTNESS 3\n#010203",
    "brightness 300\n#010203",
    "brightness +3\n#010203",
    "#010203\r brightness 9 \r\n#040506\N{LINE SEPARATOR}off\n",
)


def origin_cases() -> list[dict]:
    cases = json.loads(ORIGINS.read_text())
    for case in cases:
        provider = case["provider"]
        if "env" in case:
            origin = explicit_origin_from_env(provider, case["env"])
            origin = origin or origin_from_environment(provider, case["env"])
        else:
            processes = [ProcessInfo(**process) for process in case["processes"]]
            origin = origin_from_processes(provider, processes)
        case["expected"] = asdict(origin) if origin else None
    return cases


def animation_ids() -> list[str]:
    names = {path.stem for path in ANIMATIONS.glob("*.LED")}
    return sorted({name.removesuffix("-2").removesuffix("-8") for name in names})


def led_program_cases() -> list[dict]:
    styles = [(mode, "default", "") for mode in AgentMode]
    styles += [(AgentMode.WORKING, animation, "") for animation in animation_ids()]
    styles += [(AgentMode.WORKING, "custom", program) for program in CUSTOM_PROGRAMS]
    return [
        {
            "mode": mode.value,
            "style": style,
            "custom": custom,
            "led_count": led_count,
            "brightness": brightness,
            "program": program_for_agent_mode(
                mode,
                led_count=led_count,
                brightness=brightness,
                animation_style=style,
                custom_program=custom,
            ),
        }
        for (mode, style, custom), led_count, brightness in product(
            styles, LED_COUNTS, (0, 16, 127, 255)
        )
    ]


def battery_program_cases() -> list[dict]:
    states = (
        {"is_plugged": False, "is_charging": False, "is_charged": False, "adapter_watts": 0},
        {"is_plugged": True, "is_charging": True, "is_charged": False, "adapter_watts": 30},
        {"is_plugged": True, "is_charging": True, "is_charged": False, "adapter_watts": 140},
        {"is_plugged": True, "is_charging": True, "is_charged": False, "adapter_watts": 60},
        {"is_plugged": True, "is_charging": False, "is_charged": True, "adapter_watts": 96},
    )
    return [
        {
            **state,
            "percent": percent,
            "full_charge_watts": baseline,
            "led_count": led_count,
            "brightness": brightness,
            "program": program_for_battery(
                BatterySnapshot(percent=percent, full_charge_watts=baseline, **state),
                led_count=led_count,
                brightness=brightness,
            ),
        }
        for percent, state, baseline, led_count, brightness in product(
            range(0, 101, 5), states, (96, 100), LED_COUNTS, (16, 255)
        )
    ]


RECORDS = {
    ORIGINS: origin_cases,
    LED_PROGRAMS: led_program_cases,
    BATTERY_PROGRAMS: battery_program_cases,
    PROGRAM_UPDATES: update_cases,
    PROGRAM_SEQUENCES: lambda: sequence_cases(56),
    SOCKET_ANSWERS: socket_cases,
    SETTINGS: lambda: settings_cases(60),
    SERVICE_STEPS: lambda: service_cases(16),
    HOOKS: lambda: hook_cases(240),
    STATUS_VIEWS: lambda: view_cases(60),
    OSC_LINES: lambda: osc_cases(300),
    AGENT_CONFIGS: lambda: config_cases(80),
    MENUS: lambda: menu_cases(0, 60),
    OPENINGS: lambda: open_cases(0, 300),
    MENU_STATES: lambda: state_cases(20),
    DISCOVERIES: lambda: discovery_cases(60),
    DOT_TRANSFERS: lambda: dot_cases(60),
    PRO_UPLOADS: lambda: pro_cases(24),
    PRO_STATUSES: lambda: pro_status_cases(200),
    STATUS_FILES: lambda: status_file_cases(40),
    TEMPERATURES: temperature_cases,
}


def document(cases: list[dict]) -> str:
    rows = ",\n".join(json.dumps(case, ensure_ascii=False) for case in cases)
    return f"[\n{rows}\n]\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    check = parser.parse_args().check
    with tempfile.TemporaryDirectory() as empty_folder, chdir(empty_folder):
        return record_all(check=check)


def record_all(*, check: bool) -> int:
    changed = 0
    for path, record in RECORDS.items():
        name = path.relative_to(CRATES)
        answers = document(record())
        if check:
            recorded = path.read_text(encoding="utf-8") if path.exists() else ""
            if answers != recorded:
                changed += 1
                new = set(answers.split("\n")) - set(recorded.split("\n"))
                print(f"{name}: {len(new)} answers are new or different")
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(answers, encoding="utf-8")
        print(f"{name}: {answers.count(chr(10)) - 2} cases")
    return 1 if changed else 0


if __name__ == "__main__":
    sys.exit(main())
