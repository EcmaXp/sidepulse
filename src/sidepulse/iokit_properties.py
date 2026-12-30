"""Read IOKit registry properties in-process, without an ioreg child."""

from __future__ import annotations

import ctypes
import plistlib
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from functools import cache
from typing import Any

from .power_source_notifications import CORE_FOUNDATION_FRAMEWORK, IOKIT_FRAMEWORK


CF_STRING_ENCODING_UTF8 = 0x08000100
CF_PROPERTY_LIST_BINARY_FORMAT = 200

_reported_fallbacks: set[str] = set()


def read_bool_property(service_name: str, key: str) -> bool | None:
    """Return a boolean property, or None when the service does not have it."""
    iokit, core = _frameworks()
    with _matching_service(service_name) as service:
        key_ref = core.CFStringCreateWithCString(
            None, key.encode(), CF_STRING_ENCODING_UTF8
        )
        if not key_ref:
            raise OSError(f"Core Foundation refused the key {key}")
        with _released(key_ref):
            value = iokit.IORegistryEntryCreateCFProperty(service, key_ref, None, 0)
    if not value:
        return None
    with _released(value):
        if core.CFGetTypeID(value) != core.CFBooleanGetTypeID():
            raise TypeError(f"{service_name} {key} is no boolean")
        return bool(core.CFBooleanGetValue(value))


def read_properties(service_name: str) -> dict[str, Any]:
    """Return all properties of a service, as `ioreg -a` prints them."""
    iokit, core = _frameworks()
    properties = ctypes.c_void_p()
    with _matching_service(service_name) as service:
        error = iokit.IORegistryEntryCreateCFProperties(
            service, ctypes.byref(properties), None, 0
        )
    if error or not properties.value:
        raise OSError(f"IOKit returned no properties for {service_name}")
    with _released(properties):
        data = core.CFPropertyListCreateData(
            None, properties, CF_PROPERTY_LIST_BINARY_FORMAT, 0, None
        )
    if not data:
        raise OSError(f"the properties of {service_name} are no property list")
    with _released(data):
        return plistlib.loads(
            ctypes.string_at(core.CFDataGetBytePtr(data), core.CFDataGetLength(data))
        )


def report_fallback(reading: str, error: Exception) -> None:
    """Say once per reading that ioreg replaces the in-process read."""
    if reading not in _reported_fallbacks:
        _reported_fallbacks.add(reading)
        print(f"sidepulse: {reading}: using ioreg, because {error!r}", file=sys.stderr)


@contextmanager
def _matching_service(name: str) -> Iterator[int]:
    """Look a service up; the lookup itself releases the matching dictionary."""
    iokit, _ = _frameworks()
    service = iokit.IOServiceGetMatchingService(0, iokit.IOServiceMatching(name.encode()))
    if not service:
        raise OSError(f"IOKit has no service {name}")
    try:
        yield service
    finally:
        iokit.IOObjectRelease(service)


@contextmanager
def _released(reference: Any) -> Iterator[None]:
    _, core = _frameworks()
    try:
        yield
    finally:
        core.CFRelease(reference)


@cache
def _frameworks() -> tuple[ctypes.CDLL, ctypes.CDLL]:
    iokit = ctypes.CDLL(IOKIT_FRAMEWORK)
    core = ctypes.CDLL(CORE_FOUNDATION_FRAMEWORK)
    ref = ctypes.c_void_p
    port = ctypes.c_uint32
    options = ctypes.c_uint32
    for function, result, arguments in (
        (iokit.IOServiceMatching, ref, [ctypes.c_char_p]),
        (iokit.IOServiceGetMatchingService, port, [port, ref]),
        (iokit.IOObjectRelease, ctypes.c_int, [port]),
        (iokit.IORegistryEntryCreateCFProperty, ref, [port, ref, ref, options]),
        (
            iokit.IORegistryEntryCreateCFProperties,
            ctypes.c_int,
            [port, ctypes.POINTER(ref), ref, options],
        ),
        (
            core.CFStringCreateWithCString,
            ref,
            [ref, ctypes.c_char_p, ctypes.c_uint32],
        ),
        (
            core.CFPropertyListCreateData,
            ref,
            [ref, ref, ctypes.c_long, ctypes.c_ulong, ref],
        ),
        (core.CFDataGetBytePtr, ref, [ref]),
        (core.CFDataGetLength, ctypes.c_long, [ref]),
        (core.CFGetTypeID, ctypes.c_ulong, [ref]),
        (core.CFBooleanGetTypeID, ctypes.c_ulong, []),
        (core.CFBooleanGetValue, ctypes.c_ubyte, [ref]),
        (core.CFRelease, None, [ref]),
    ):
        function.restype = result
        function.argtypes = arguments
    return iokit, core
