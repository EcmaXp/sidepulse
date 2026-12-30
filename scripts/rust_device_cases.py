"""Device cases for the Rust crates: recorded replies, and what Python makes of them.

No device is opened here: every transfer and every block comes from a stand-in.
"""

from __future__ import annotations

import hashlib
import random
import struct
import tempfile
from collections.abc import Callable
from itertools import groupby
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from sidepulse import device_writer, readonly_control, status_reader, temperature, usb_control, usb_discovery
from sidepulse._vendor import read2me

APPLIED, BUSY, RECEIVING, INVALID = 3, 2, 1, 4
DOT_SERIALS = ("SPD-000001", "SPD-000002")
SERIALS = (*DOT_SERIALS, "PRO-1")
NAMES = ("SidePulse", "SidePulsePro", "SIDEPULSE DOT", "PulseDot", "Pulse-Dot 2", "sidepulsedot", "Backup", "pulse",
         "Macintosh HD", ".timemachine")
VERSIONS = ("1.1.18", "v1.1", "1.1.0", "1.1.0-rc1", "1.0.9", "2.0-beta+x", "1", "1.2.3.4", "", "x", "1.1.14", "1.1.0+b")


class FakeTime:
    def __init__(self) -> None:
        self.now_ms = 0

    def monotonic(self) -> float:
        return self.now_ms / 1000

    def sleep(self, seconds: float) -> None:
        self.now_ms += round(seconds * 1000)


class ScriptedDot(usb_control.Device):
    def __init__(self, answer: Callable[[int, int, int, bytes], bytes]) -> None:
        self.handle = None
        self.answer = answer
        self.transfers: list[dict] = []

    def _transfer(self, request_type: int, request: int, value: int, data: bytes) -> bytes:
        transfer = {"request": request, "value": value}
        if request_type == 0x40:
            transfer["data"] = data.hex()
        else:
            transfer["length"] = len(data)
        self.transfers.append(transfer)
        try:
            reply = self.answer(request_type, request, value, data)
        except BrokenPipeError:
            transfer["error"] = "stalled"
            raise
        except OSError:
            transfer["error"] = "failed"
            raise
        transfer["reply"] = reply.hex()
        return reply


def spc2(ident: int, state: int, length: int, received: int, applied: int, *, reserved: int = 0) -> bytes:
    return b"SPC2" + struct.pack("<HBBHHHH", ident, state, reserved, length, received, applied % 65536, 7)


def spi1(rng: random.Random) -> bytes:
    version = rng.choice((b"1.1.17", b"1.1.18-rc1", b"", b"1 2", b"9" * 31)).ljust(32, b"\0")
    data = bytearray(b"SPI1" + bytes((1, rng.choice((1, 2, 3, 5, 5, 4)), rng.choice((2, 4, 2, 2, 8)), rng.randrange(8))))
    data += struct.pack("<I", rng.choice((0, 1, 42, 1234567))) + version + bytes(4)
    if rng.random() < 0.3:
        data[rng.randrange(len(data))] = rng.randrange(256)
    return bytes(data[: rng.choice((48, 48, 48, 48, 47))])


def dot_info_case(rng: random.Random) -> dict:
    def answer(_kind: int, request: int, _value: int, _data: bytes) -> bytes:
        if request == 0x54:
            if rng.random() < 0.3:
                raise rng.choice((BrokenPipeError, OSError))("USB")
            return spi1(rng)
        if rng.random() < 0.2:
            raise OSError("USB")
        return rng.choice((spc2(1, 0, 0, 0, 0), spc2(1, 9, 0, 0, 0), b"SPC2"))

    dot = ScriptedDot(answer)
    dots: tuple = ()
    with (
        mock.patch.object(usb_control, "enumerate_addresses", lambda: [(20, 3)]),
        mock.patch.object(usb_control, "Device", lambda **_address: dot),
    ):
        dots = usb_discovery.dots(force=True)
    found = [{**{name: info[name] for name in ("version", "serial", "led_count")},
              "is_legacy": "storage_active" not in info, "root": str(info["root"])} for info in dots]
    return {"kind": "info", "transfers": dot.transfers, "found": found}


def dot_write_case(rng: random.Random) -> dict:
    program = bytes(rng.randrange(32, 127) for _ in range(rng.choice((0, 1, 5, 40, 512, 513))))
    before = rng.randrange(1, 4)
    applied = rng.choice((0, 7, 65535))
    script = {"sent": None, "waits": rng.choice((0, 0, 1, 5, 1000)), "fault": rng.choice(
        ("", "", "", "", "lost", "invalid", "aborted", "short", "applied", "out", "out lost", "garbage", "other id"))}
    first = rng.choice((0, 0, 0, APPLIED, APPLIED, BUSY, 9))

    def answer(_kind: int, request: int, value: int, _data: bytes) -> bytes:
        fault = script["fault"]
        if request == 0x50:
            script["sent"] = value
            if fault.startswith("out"):
                raise OSError("USB")
            return _data
        ident, length = script["sent"], len(program)
        if ident is None:
            return spc2(before, first, 0, 0, applied)
        if fault in ("lost", "out lost"):
            raise OSError("USB")
        if fault == "garbage":
            return b"SPC1" + bytes(12)
        if script["waits"]:
            script["waits"] -= 1
            return rng.choice((spc2(ident, BUSY, length, length, applied), spc2(before, APPLIED, 0, 0, applied),
                               spc2(ident, RECEIVING, length, 0, applied)))
        if fault == "other id":
            return spc2(before, APPLIED, length, length, applied + 1)
        state = {"invalid": INVALID, "aborted": 5}.get(fault, APPLIED)
        received = length - 1 if fault == "short" else length
        return spc2(ident, state, length, received, applied + (2 if fault == "applied" else 1))

    dot = ScriptedDot(answer)
    ids = [before - 1, *(rng.randrange(65535) for _ in range(3))] if rng.random() < 0.5 else [rng.randrange(4, 65535)]
    numbers = iter(ids)
    with (
        mock.patch.object(usb_control, "time", FakeTime()),
        mock.patch.object(usb_control, "secrets", SimpleNamespace(randbelow=lambda _limit: next(numbers))),
    ):
        try:
            dot.write(program)
            result = "ok"
        except usb_control.UncertainUSBWriteError:
            result = "uncertain"
        except (OSError, ValueError, RuntimeError):
            result = "refused"
    return {"kind": "write", "program": program.hex(), "ids": [number + 1 for number in ids],
            "transfers": dot.transfers, "result": result}


def dot_cases(count: int) -> list[dict]:
    return [make(random.Random(seed)) for make in (dot_info_case, dot_write_case) for seed in range(count)]


class FakePro(read2me.Channel):
    def __init__(self, rng: random.Random) -> None:
        self.fd = -1
        self.rng = rng
        self.fault = rng.choice(("", "", "", "", "deaf", "torn", "drop", "echo", "error", "crc", "slow", "stuck", "busy"))
        self.waits = rng.choice((0, 1, 4))
        self.symbols = rng.choice((0, 5, 2**32 - 3))
        self.capacity = rng.choice((512, 512, 262144, 100))
        self.state, self.error, self.ident, self.crc = 0, 0, rng.randrange(3), 0
        self.total = self.received = rng.choice((0, 40, 512))
        self.pending: list[int] = []
        self.sent: list[int] = []
        self.blocks: list[str] = []
        self.frames = 0
        if self.fault == "busy":
            self.state = 2

    def close(self) -> None:
        pass

    def read(self, symbol: int) -> bytes:
        if symbol != 18:
            self.sent.append(symbol)
            self.accept(symbol)
            return bytes(512)
        text = self.status_text()
        self.blocks.append(text)
        return bytes(256) + b"<!--READ2ME1:" + text.encode() + b"-->\n" + bytes(512 - 256 - 13 - 128 - 4)

    def accept(self, symbol: int) -> None:
        if self.fault != "deaf":
            self.symbols += 2 if self.fault == "echo" else 1
        self.pending.append(symbol)
        if self.pending[-6:] == list(read2me.START):
            self.pending = []
        elif self.pending[-6:] == list(read2me.STOP):
            digits = self.pending[:-6]
            self.pending = []
            self.frames += 1
            if self.fault == "drop" and self.frames < 3:
                return
            if self.fault == "stuck":
                return
            packet = bytes(high << 4 | low for high, low in zip(digits[::2], digits[1::2], strict=True))
            assert read2me.crc16(packet[:-2]) == int.from_bytes(packet[-2:], "big")
            self.ident = int.from_bytes(packet[1:5], "big")
            data = packet[6 + packet[5] + 10 : -2]
            self.total = self.received = len(data)
            self.crc = read2me.crc16(data) ^ (self.fault == "crc")
            self.state = 2

    def status_text(self) -> str:
        if self.state == 2 and self.fault not in ("slow", "busy"):
            if self.waits:
                self.waits -= 1
            else:
                self.state, self.error = (4, 7) if self.fault == "error" else (3, 0)
        data = bytearray(b"READ2ME1" + bytes((1, self.state, self.error, 0)))
        data += struct.pack(">8I", self.ident, self.total, self.received, 0, 0, self.symbols % 2**32, 0, self.capacity)
        data += struct.pack(">HIII", self.crc, 1000, len(self.sent), 0) + bytes((0, 0, 0, 0))
        data += struct.pack(">H", read2me.crc16(bytes(data)))
        if self.fault == "torn" and self.rng.random() < 0.6:
            data[self.rng.randrange(len(data))] ^= 1 << self.rng.randrange(8)
        return data.hex()


def pro_cases(count: int) -> list[dict]:
    cases = []
    for seed in range(count):
        rng = random.Random(seed)
        pro = FakePro(rng)
        program = bytes(rng.randrange(32, 127) for _ in range(rng.choice((1, 40, 101, 512))))
        ids = [rng.randrange(5) for _ in range(4)] + [77]
        numbers = iter(ids)
        with (
            mock.patch.object(read2me, "time", FakeTime()),
            mock.patch.object(read2me, "secrets", SimpleNamespace(randbelow=lambda _limit, numbers=numbers: next(numbers))),
        ):
            try:
                pro.upload(program, "LEDS.LED", retries=1, completion_timeout=5)
                is_written = True
            except (OSError, ValueError, RuntimeError):
                is_written = False
        cases.append({"program": program.hex(), "ids": [number + 1 for number in ids],
                      "blocks": [[len(list(same)), text] for text, same in groupby(pro.blocks)],
                      "sent": len(pro.sent), "sent_sha256": hashlib.sha256(bytes(pro.sent)).hexdigest(),
                      "is_written": is_written})
    return cases


def pro_status_case(rng: random.Random) -> dict:
    data = bytearray(rng.choice((b"READ2ME1",) * 9 + (b"READ2ME2",)))
    data += bytes((rng.choice((1,) * 9 + (2,)), rng.randrange(6), rng.randrange(10), rng.randrange(5)))
    data += bytes(rng.randrange(256) for _ in range(46))
    data += bytes((rng.choice((0, 1, 1, 2)), rng.randrange(3), rng.randrange(3), 0))
    data += struct.pack(">H", read2me.crc16(bytes(data)))
    if rng.random() < 0.1:
        data[rng.randrange(64)] ^= 1
    text = data.hex()
    if rng.random() < 0.1:
        text = text.upper()
    start = rng.choice(("<!--READ2ME1:",) * 9 + ("<!--READ2ME2:",))
    end = rng.choice(("-->\n",) * 9 + ("--> ",))
    block = (bytes(256) + start.encode() + text.encode() + end.encode()).ljust(rng.choice((512,) * 9 + (511,)), b"\0")
    try:
        status = read2me.decode_status(block)
    except ValueError:
        return {"block": block[256:].decode().rstrip("\0"), "length": len(block), "status": None}
    names = ("target", "transfer_id", "total", "received", "symbols", "capacity", "payload_crc16", "read_requests")
    numbers = [read2me.STATES.index(status["state"]), read2me.ERRORS.index(status["error"]), *(status[name] for name in names)]
    return {"block": block[256:].decode().rstrip("\0"), "length": len(block), "status": numbers}


def pro_status_cases(count: int) -> list[dict]:
    return [pro_status_case(random.Random(seed)) for seed in range(count)]


def random_status(rng: random.Random) -> str:
    lines = []
    if rng.random() < 0.8:
        lines.append(f"serial {rng.choice(SERIALS)}")
    for name in ("app_version", "release_version", "firmware_version"):
        if rng.random() < 0.5:
            lines.append(f"{name}{rng.choice((' ', chr(9), '   '))}{rng.choice(VERSIONS)}")
    lines += rng.sample(["", "alone", "  led_count 8  ", "note a b c", "\0\0"], 2)
    rng.shuffle(lines)
    return rng.choice(("\n", "\r\n")).join(lines) + rng.choice(("", "\n", "\0\0\0"))


def discovery_case(rng: random.Random) -> dict:
    volumes = [{"name": name, "status": random_status(rng) if rng.random() < 0.6 else None,
                "has_leds": rng.random() < 0.4, "is_folder": rng.random() < 0.9}
               for name in rng.sample(NAMES, rng.randrange(5))]
    dots = []
    for address in sorted(rng.sample(range(1, 6), rng.randrange(3))):
        info = {"bus": 20, "address": address, "version": "1.1.17", "serial": rng.choice(DOT_SERIALS), "led_count": 2}
        if rng.random() < 0.3:
            info |= {"version": "unknown", "serial": "unassigned"}
        else:
            info["storage_active"] = True
        dots.append(info)
    addresses = {volume["name"]: rng.choice((None, 1, 2, 3, 4, 5)) for volume in volumes}

    def address_of(root: Path) -> tuple[int, int]:
        if addresses[root.name] is None:
            raise OSError("no address")
        return 20, addresses[root.name]

    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        for volume in volumes:
            root = folder / volume["name"]
            if not volume["is_folder"]:
                root.write_text("")
                continue
            root.mkdir()
            if volume["status"] is not None:
                (root / "STATUS.TXT").write_bytes(volume["status"].encode())
            if volume["has_leds"]:
                (root / "LEDS.LED").write_text("off")
        found = [{**info, "root": usb_control.USB_DEVICE_ROOT / f"Dot-{info['bus']:03d}-{info['address']:03d}"} for info in dots]
        with (
            mock.patch.object(device_writer, "default_mount_roots", lambda: (folder,)),
            mock.patch.object(usb_discovery, "dots", lambda **_options: tuple(found)),
            mock.patch.object(readonly_control, "usb_address_for_volume", address_of),
            mock.patch.object(status_reader, "read_status_bytes", lambda path, max_bytes: path.read_bytes()[:max_bytes]),
        ):
            candidates = [vars(candidate) | {"root": str(candidate.root), "target": str(candidate.target)}
                          for candidate in device_writer.discover_devices()]
        text = [{key: value.replace(str(folder), "/mounts") if isinstance(value, str) else value
                 for key, value in candidate.items()} for candidate in candidates]
    dots = [{**{name: info[name] for name in ("bus", "address", "version", "serial", "led_count")},
             "is_legacy": "storage_active" not in info} for info in dots]
    return {"volumes": volumes, "dots": dots, "addresses": addresses, "devices": text}


def discovery_cases(count: int) -> list[dict]:
    with mock.patch.dict("os.environ"):
        device_writer.os.environ.pop("SIDEPULSE_MOUNT_ROOTS", None)
        return [discovery_case(random.Random(seed)) for seed in range(count)]


def read_only_model(status: str) -> str | None:
    with mock.patch.object(readonly_control, "read_status_bytes", lambda _path: status.encode()):
        try:
            return readonly_control.read_device_info(Path("/mounts/x"))[0]
        except device_writer.DeviceWriteError:
            return None


def status_file_cases(count: int) -> list[dict]:
    statuses = [random_status(random.Random(seed)) for seed in range(count)]
    statuses += [f"app_version {version}" for version in VERSIONS]
    statuses += [f"release_version {version}\nfirmware_version 3" for version in VERSIONS]
    return [{"status": status, "read_only_model": read_only_model(status)} for status in statuses]


def temperature_cases() -> list[dict]:
    floats = [struct.pack("<f", value) for value in (0.0, 41.25, 41.35, 129.96, 130.0, -3.0, float("nan"), float("inf"))]
    fixed = [value.to_bytes(2, "big", signed=True) for value in (0, 10560, 10573, -256, 32767)]
    samples = [(b"flt ", data) for data in floats] + [(b"sp78", data) for data in fixed]
    samples += [(b"flt ", b"ab"), (b"sp78", b"abcd"), (b"ui8 ", b"a")]
    return [{"type": kind.decode(), "data": data.hex(), "value": temperature.decode_temperature(kind, data)}
            for kind, data in samples]
