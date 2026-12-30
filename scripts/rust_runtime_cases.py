"""Settings and service cases for the Rust crates: the inputs, and what Python does.

Every effect on the Mac is a stand-in here. No sleep setting, device or program of
this computer is touched: the modules that could start one get a guard instead of
subprocess.
"""

from __future__ import annotations

import json
import random
import tempfile
import threading
from collections.abc import Iterator
from contextlib import ExitStack, contextmanager, nullcontext
from datetime import datetime, timedelta, timezone
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from sidepulse import audit, daemon_runtime, keep_awake, lid_sleep, service, settings, status_reader
from sidepulse.battery import BatterySnapshot
from sidepulse.collector import MonitorSnapshot, aggregate_status
from sidepulse.device_writer import DeviceCandidate, DeviceWriteError
from sidepulse.lid_sleep import MacSleepSnapshot
from sidepulse.models import AgentMode, AgentStatus
from sidepulse.settings import ANIMATION_STATES, load_settings
from sidepulse.temperature import TemperatureReader

START_MS = 1_800_000_000_000
START_LOCAL = datetime(2027, 1, 4, 22, 0)
MODES = [mode.value for mode in AgentMode]
PRO = {"root": "/Volumes/SidePulse", "target": "/Volumes/SidePulse/LEDS.LED", "reason": "contains LEDS.LED",
       "device_id": "sidepulse:PRO-1", "model": "SidePulse Pro", "version": "1.1.18", "serial": "PRO-1",
       "connection": "drive", "led_count": 8}
DOT = {"root": "/dev/sidepulse-usb/Dot-001-002", "target": "/dev/sidepulse-usb/Dot-001-002", "reason": "USB control",
       "device_id": "sidepulse:DOT-1", "model": "SidePulse Dot", "version": "1.1.17", "serial": "DOT-1",
       "connection": "USB", "led_count": 2}
OLD = {"root": "/Volumes/PulseDot", "target": "/Volumes/PulseDot/LEDS.LED", "reason": "name matches device",
       "device_id": None, "model": "", "version": "unknown", "serial": "unassigned", "connection": "drive",
       "led_count": None}
ODD_VALUES = (None, True, False, 0, 1, -5, 3.5, 1e9, "", "agents", "text", [], [1], {}, {"a": 1})


def random_settings(rng: random.Random) -> dict:
    def maybe(value: object, chance: float = 0.12) -> object:
        return rng.choice(ODD_VALUES) if rng.random() < chance else value

    def device(identity: str, path: str) -> dict:
        return {"id": identity, "name": maybe("Name"), "path": maybe(path),
                "led_display": maybe(rng.choice(("agent", "battery", "custom"))),
                "brightness": maybe(rng.choice((0, 16, 127.5, 128.5, 255, 300)))}

    animations = ("cyan-roll", "neon-roll", "purple-tide", "lid-closed", "lid-open", "custom:mine", "custom:gone", "default", "x")
    document = {
        "led_display": maybe(rng.choice(("agent", "agent", "battery", "custom"))),
        "devices": maybe([device(*pair) for pair in (
            ("sidepulse:PRO-1", "/Volumes/SidePulse"), ("sidepulse-usb:DOT-1", "sidepulse-usb:DOT-1"),
            ("/Volumes/PulseDot", "/Volumes/PulseDot"), ("sidepulse:DOT-1", "x"), ("sidepulse:PRO-1", "twice"), ("", "y"),
        ) if rng.random() < 0.5]),
        "sleep_prevention_policy": maybe(rng.choice(("agents", "agents", "agents", "always", "never"))),
        "open_lid_awake_policy": rng.choice(("always", "never", None)),
        "closed_lid_awake_policy": rng.choice(("agents", "never", None)),
        "sleep_prevention": maybe({"min_battery_percent": maybe(rng.choice((0, 20, 20.5, 60, 150)))}),
        "sleep_prevention_min_battery_percent": maybe(30),
        "battery_monitoring": maybe({
            "full_charge_watts": maybe(rng.choice((None, 65, 96, -1))), "show_on_power_change": maybe(True),
            "power_change_preview_seconds": maybe(rng.choice((7, 0, 2.5))),
        }),
        "dark_hours": maybe({
            "enabled": rng.random() < 0.6, "start_minute": maybe(rng.choice((1325, 1380, 0, 600, 390))),
            "end_minute": maybe(rng.choice((390, 1400, 600))), "weekdays": maybe(rng.sample(range(-1, 9), 6)),
            "allow_waiting": maybe(rng.random() < 0.5), "allow_error": maybe(rng.random() < 0.5),
        }),
        "agent_list": maybe({"session_timeout_seconds": maybe(1800)}), "idle_timeout_seconds": maybe(900),
        "recent_session_retention_seconds": maybe(60),
        "lid_closed_animation": maybe({"program": maybe("#000000 1s"), "duration_seconds": maybe(rng.choice((0.01, 2, 30)))}),
        "lid_open_animation": maybe({"program": maybe("  "), "duration_seconds": maybe(1.5)}),
        "custom_agent_animations": maybe({
            "custom:mine": maybe({"name": maybe(" Mine "), "program": maybe("#112233\r\nrepeat\r"), "file": maybe("Mine.led")}),
            "custom:Über Größe!": {"name": "Big", "program": "#010101", "file": "../bad.LED"},
            "custom:custom-working": {"name": "Taken", "program": "", "file": ".LED"},
            "wrong": {"name": "No", "program": "#000000"},
        }),
        "agent_animations": maybe({
            state: maybe({"style": rng.choice((*animations, "custom", None, 5)), "custom_program": maybe("#0A0B0C\nrepeat")})
            for state in (*ANIMATION_STATES, "other") if rng.random() < 0.6
        }),
        "unknown_key": {"kept": True},
    }
    return {key: value for key, value in document.items() if rng.random() < 0.8}


def loaded(document: object, folder: Path) -> settings.AgentMonitorSettings:
    path = folder / "settings.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return load_settings(path)


def settings_answer(value: settings.AgentMonitorSettings) -> dict:
    everything = value.to_dict()
    kept = ("led_display", "devices", "sleep_prevention_policy", "sleep_prevention", "battery_monitoring", "dark_hours",
            "lid_closed_animation", "lid_open_animation", "agent_animations", "custom_agent_animations")
    return {
        **{key: everything[key] for key in kept},
        "session_timeout_seconds": value.session_timeout_seconds,
        "chosen": {state: [value.agent_animation(state).style, value.agent_animation(state).custom_program]
                   for state in ANIMATION_STATES},
    }


def settings_cases(count: int) -> list[dict]:
    cases = []
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        for seed in range(count):
            rng = random.Random(seed)
            document = random_settings(rng) if seed else {}
            cases.append({"document": document, "settings": settings_answer(loaded(document, folder))})
        (folder / "animations").mkdir()
        (folder / "animations" / "Mine.led").write_text("\n#ABCDEF\r\n\r\n")
        document = {"custom_agent_animations": {"custom:mine": {"name": "Mine", "file": "Mine.led", "program": "#000000"}}}
        cases.append({"document": document, "file": ["Mine.led", "\n#ABCDEF\r\n\r\n"],
                      "settings": settings_answer(loaded(document, folder))})
    return cases


class Caffeinate:
    def __init__(self, world: World) -> None:
        self.world = world
        self.is_alive = True

    def poll(self) -> int | None:
        return None if self.is_alive else 0

    def terminate(self) -> None:
        self.is_alive = False
        self.world.effects.append(["awake", False])

    def wait(self, timeout: float) -> None:
        pass


class World:
    """The computer that the service sees: its sensors, and a list of what the service does to it."""

    def __init__(self, folder: Path) -> None:
        self.folder = folder
        self.passed_ms = 0
        self.effects: list = []
        self.logs: list[str] = []
        self.rows: list[dict] = []
        self.document: dict = {}
        self.settings = loaded({}, folder)
        self.modes = ["idle_ready"]
        self.battery: dict | str = {"percent": 80}
        self.lid: bool | str | None = False
        self.external: bool | None = False
        self.has_helper = True
        self.failing: set[str] = set()
        self.devices: list | str = []
        self.sleep = {"sleep_disabled": False}
        self.processes: list[Caffeinate] = []

    @property
    def monotonic(self) -> float:
        return 1000 + self.passed_ms / 1000

    def snapshot(self, include_stale: bool = False) -> MonitorSnapshot:
        rows = tuple(
            AgentStatus(provider="p", agent_id=str(index), display_name="n", mode=AgentMode(mode),
                        updated_at=datetime.fromtimestamp(0, timezone.utc), event_name="e")
            for index, mode in enumerate(self.modes)
        )
        rows = tuple(sorted(rows, key=lambda row: row.priority))
        return MonitorSnapshot(aggregate_status(rows), rows, (), (), datetime.now(timezone.utc))

    def read_battery(self, *, full_charge_watts: float | None) -> BatterySnapshot:
        if isinstance(self.battery, str):
            raise RuntimeError(self.battery)
        return BatterySnapshot(**self.battery, full_charge_watts=full_charge_watts or 96.0)

    def read_lid(self) -> bool | None:
        if isinstance(self.lid, str):
            raise RuntimeError(self.lid)
        return self.lid

    def find_devices(self) -> list[DeviceCandidate]:
        if isinstance(self.devices, str):
            raise OSError(self.devices)
        return [DeviceCandidate(**{**row, "root": Path(row["root"]), "target": Path(row["target"])}) for row in self.devices]

    def start_caffeinate(self, *_args: object, **_more: object) -> Caffeinate:
        if "awake" in self.failing:
            raise RuntimeError("no caffeinate")
        self.effects.append(["awake", True])
        self.processes.append(Caffeinate(self))
        return self.processes[-1]

    def disable_sleep(self, is_disabled: bool) -> None:
        self.effects.append(["disablesleep", is_disabled, "disablesleep" not in self.failing])
        if "disablesleep" in self.failing:
            raise RuntimeError("no helper")

    def sleep_display(self) -> None:
        self.effects.append(["displaysleep"])
        if "displaysleep" in self.failing:
            raise RuntimeError("no display")

    def write_led(self, program: str, *, device_path: Path) -> Path:
        if str(device_path) in self.failing:
            raise DeviceWriteError("refused")
        self.effects.append(["led", str(device_path), program])
        return device_path

    def save(self, value: settings.AgentMonitorSettings) -> None:
        self.effects.append(["devices", [device.to_dict() for device in value.devices]])
        self.settings = value


def forbidden(*_args: object, **_more: object) -> None:
    raise AssertionError("a recorded case must not start a program")


@contextmanager
def running(world: World) -> Iterator[service.SidePulseService]:
    class Clock(datetime):
        @classmethod
        def now(cls, tz=None):
            if tz is None:
                return START_LOCAL + timedelta(milliseconds=world.passed_ms)
            return cls.fromtimestamp((START_MS + world.passed_ms) / 1000, tz)

    clock = SimpleNamespace(monotonic=lambda: world.monotonic)
    no_programs = SimpleNamespace(run=forbidden, Popen=forbidden, DEVNULL=None)
    temperatures = mock.create_autospec(TemperatureReader, instance=True)
    temperatures.read.return_value = {"cpu_temperature_c": 51.5, "case_temperature_c": None}
    with ExitStack() as patches:
        for target, name, value in (
            (keep_awake, "subprocess", no_programs), (lid_sleep, "subprocess", no_programs),
            (daemon_runtime, "time", clock), (service, "time", clock), (settings, "datetime", Clock), (audit, "datetime", Clock),
            (daemon_runtime, "TemperatureReader", lambda: temperatures),
            (daemon_runtime, "KeepAwakeController",
             partial(keep_awake.KeepAwakeController, process_factory=world.start_caffeinate)),
            (daemon_runtime, "ClosedLidAwakeController",
             partial(lid_sleep.ClosedLidAwakeController, sleep_disabled_setter=world.disable_sleep, process_factory=forbidden)),
            (daemon_runtime, "sleep_helper_installed", lambda: world.has_helper),
            (daemon_runtime, "run_pmset_displaysleepnow", world.sleep_display),
            (daemon_runtime, "external_display_is_active", lambda: world.external),
            (daemon_runtime, "read_battery_snapshot", world.read_battery), (daemon_runtime, "read_lid_closed", world.read_lid),
            (daemon_runtime, "read_mac_sleep_snapshot", lambda: MacSleepSnapshot(**world.sleep)),
            (daemon_runtime, "append_status_history_record", lambda row: world.rows.append(row)),
            (daemon_runtime, "discover_devices", world.find_devices),
            (daemon_runtime, "log_runtime", lambda line: world.logs.append(line)),
            (daemon_runtime, "device_write_lock", nullcontext), (daemon_runtime, "load_settings", lambda: world.settings),
            (service, "load_settings", lambda: world.settings), (settings, "save_settings", world.save),
            (service, "write_led_program", world.write_led),
            (service, "led_count_for_target", lambda target: 2 if "Dot" in str(target) else 8),
            (status_reader, "read_status_bytes", lambda path, max_bytes: world.effects.append(["keepalive", str(path)])),
        ):
            patches.enter_context(mock.patch.object(target, name, value))
        running_service = object.__new__(service.SidePulseService)
        vars(running_service).update(
            monitor=world, last_program_by_target={}, output_errors={}, output_lock=threading.RLock(), outputs_enabled=True,
            keep_awake_enabled=True, ui_pause_until=0.0, manual_pause_until=0.0, battery_preview_until=0.0, animation_until=0.0,
        )
        running_service.runtime = daemon_runtime.DaemonRuntime(running_service)
        running_service.runtime.is_mac = True
        running_service.runtime.device_events = SimpleNamespace(
            changed=threading.Event(), close=lambda: None, update=lambda *_: None)
        yield running_service


def random_battery(rng: random.Random) -> dict | str:
    if rng.random() < 0.08:
        return "no battery data"
    is_plugged = rng.random() < 0.5
    return {
        "percent": rng.choice((5, 15, 19, 20, 21, 50, 55, 85, 100)), "is_plugged": is_plugged,
        "is_charging": is_plugged and rng.random() < 0.6, "is_charged": is_plugged and rng.random() < 0.2,
        "battery_present": rng.random() < 0.95, "adapter_connected": is_plugged, "adapter_watts": rng.choice((-1, 30, 60, 96)),
        "battery_watts": rng.choice((-12.345, 8.675, 0.125)), "adapter_voltage": rng.choice((0.0, 20.005)),
        "adapter_current": rng.choice((0.0, 3.255)), "adapter_name": "Charger",
    }


def random_change(rng: random.Random, world: World) -> dict:
    kind = rng.choice(("modes",) * 6 + ("lid",) * 4 + ("battery",) * 3 + ("settings",) * 2 + (
        "external", "has_helper", "failing", "devices", "sleep", "dies"))
    sleep_flags = ("sleep_disabled", "prevent_system_sleep", "prevent_user_idle_system_sleep",
                   "prevent_user_idle_display_sleep", "user_is_active")
    value: object = None
    if kind == "modes":
        value = [rng.choice(MODES) for _ in range(rng.choice((0, 1, 1, 2, 3)))]
    elif kind == "lid":
        value = rng.choice((True, True, False, False, None, "no lid data"))
    elif kind == "battery":
        value = random_battery(rng)
    elif kind == "settings":
        value = random_settings(rng)
    elif kind == "external":
        value = rng.choice((True, False, False, None))
    elif kind == "has_helper":
        value = rng.random() < 0.7
    elif kind == "failing":
        names = ("awake", "disablesleep", "displaysleep", PRO["target"], DOT["target"])
        value = [name for name in names if rng.random() < 0.25]
    elif kind == "devices":
        value = "no mounts" if rng.random() < 0.1 else [row for row in (PRO, DOT, OLD) if rng.random() < 0.7]
    elif kind == "sleep":
        value = {name: rng.choice((True, False, None)) for name in sleep_flags}
        if rng.random() < 0.3:
            value["error"] = "no assertions"
    return {"kind": kind, "value": value}


def random_command(rng: random.Random, targets: list[str]) -> dict:
    commands = [
        {"type": "output_control", "enabled": rng.random() < 0.6}, {"type": "output_control", "pause_seconds": 5},
        {"type": "output_control", "battery_preview_seconds": 10}, {"type": "output_control", "keep_awake_enabled": rng.random() < 0.6},
        {"type": "play_lid_animation", "kind": rng.choice(("open", "closed", "ajar"))},
        {"type": "play_lid_animation", "kind": "open", "program": rng.choice(("#00FF00\\nrepeat", "", 5)),
         "duration_seconds": rng.choice((2, 0, "1", 4000))},
    ]
    if targets:
        commands.append({"type": "write_led", "program": rng.choice(("off", "#FF0000")), "target": rng.choice(targets),
                         "hold_seconds": rng.choice((0, 3))})
    return {"v": 1, **rng.choice(commands)}


def apply(world: World, running_service: service.SidePulseService, change: dict) -> None:
    kind, value = change["kind"], change["value"]
    if kind == "settings":
        world.settings = loaded(value, world.folder)
    elif kind == "dies":
        for process in world.processes:
            process.is_alive = False
    elif kind == "failing":
        world.failing = set(value)
    else:
        setattr(world, kind, value)
        if kind == "devices":
            running_service.runtime.device_events.changed.set()


def answered(running_service: service.SidePulseService, command: dict) -> dict:
    try:
        return running_service.handle_command(command)
    except (ValueError, OSError, TypeError) as error:
        return {"ok": False, "error": str(error)}
    except Exception:
        return {"ok": False, "error": "Could not account report"}


def service_case(seed: int, length: int) -> dict:
    rng = random.Random(seed)
    steps = []
    with tempfile.TemporaryDirectory() as folder:
        world = World(Path(folder))
        with running(world) as running_service:
            changes = [{"kind": "devices", "value": [PRO, DOT, OLD]}, {"kind": "settings", "value": random_settings(rng)}]
            for _ in range(length):
                passed_ms = rng.choice((1000, 1000, 1000, 1000, 2000, 15_000, 60_000, 300_000, 3_600_000))
                world.passed_ms += passed_ms
                world.effects, world.logs, world.rows = [], [], []
                for change in changes:
                    apply(world, running_service, change)
                step: dict = {"passed_ms": passed_ms, "changes": changes}
                if rng.random() < 0.2:
                    targets = [str(device.target) for device in running_service.runtime.devices]
                    step["command"] = random_command(rng, targets)
                    step["answer"] = json.loads(json.dumps(answered(running_service, step["command"])))
                running_service.runtime.poll()
                running_service.sync_outputs()
                step |= {"effects": world.effects, "logs": world.logs, "rows": world.rows,
                         "errors": dict(running_service.output_errors), "view": view(running_service)}
                steps.append(step)
                changes = [random_change(rng, world) for _ in range(rng.choice((0, 0, 1, 1, 2)))]
            world.effects = []
            running_service.runtime.close()
            return {"steps": steps, "end": world.effects}


def view(running_service: service.SidePulseService) -> dict:
    shown = running_service.runtime.view
    names = ("battery_error", "lid_closed", "lid_error", "sleep_error", "keep_awake_enabled", "keep_awake_active",
             "closed_lid_awake_active", "battery_safeguard_active")
    return {name: shown[name] for name in names} | {"battery_preview_until": running_service.battery_preview_until}


def service_cases(count: int, length: int = 30) -> list[dict]:
    return [service_case(seed, length) for seed in range(count)]
