"""Offline checks of the in-process lid and battery reads and their ioreg fallback."""

import io
import plistlib
import subprocess
import unittest
from contextlib import redirect_stderr
from unittest import mock

from sidepulse import battery, iokit_properties, lid_sleep

BATTERY = {
    "CurrentCapacity": 55,
    "ExternalConnected": True,
    "Amperage": -1500,
    "Voltage": 12000,
}
LID_OPEN = '"AppleClamshellState" = No'


def completed(stdout):
    return subprocess.CompletedProcess([], 0, stdout=stdout)


class IOKitReads(unittest.TestCase):
    def enter(self, context):
        value = context.__enter__()
        self.addCleanup(context.__exit__, None, None, None)
        return value

    def setUp(self):
        iokit_properties._reported_fallbacks.clear()
        self.ioreg = self.enter(mock.patch("subprocess.run"))
        self.enter(
            mock.patch.object(battery, "default_full_charge_watts", return_value=100.0)
        )
        self.properties = self.enter(
            mock.patch.object(battery, "read_properties", return_value=dict(BATTERY))
        )
        self.lid = self.enter(
            mock.patch.object(lid_sleep, "read_bool_property", return_value=True)
        )
        self.stderr = io.StringIO()
        self.enter(redirect_stderr(self.stderr))

    def test_both_values_come_without_a_process(self):
        snapshot = battery.read_battery_snapshot()

        self.assertEqual((snapshot.percent, snapshot.amperage), (55, -1.5))
        self.assertIs(lid_sleep.read_lid_closed(), True)
        self.lid.return_value = None
        self.assertIsNone(lid_sleep.read_lid_closed())
        self.ioreg.assert_not_called()

    def test_the_charge_setting_counts_on_both_paths(self):
        native = battery.read_battery_snapshot(full_charge_watts=65)
        self.properties.side_effect = OSError("gone")
        self.ioreg.return_value = completed(plistlib.dumps([BATTERY]))
        fallback = battery.read_battery_snapshot(full_charge_watts=65)

        self.assertEqual(native.full_charge_watts, 65.0)
        self.assertEqual(native, fallback)

    def test_any_error_falls_back_to_ioreg_and_is_reported_once(self):
        for error in (OSError("gone"), plistlib.InvalidFileException(), TypeError()):
            with self.subTest(error=error):
                self.properties.side_effect = self.lid.side_effect = error
                self.ioreg.return_value = completed(plistlib.dumps([BATTERY]))
                self.assertEqual(battery.read_battery_snapshot().percent, 55)
                self.ioreg.return_value = completed(LID_OPEN)
                self.assertIs(lid_sleep.read_lid_closed(), False)

        self.assertEqual(len(self.stderr.getvalue().splitlines()), 2)

    def test_a_partial_battery_dictionary_is_not_read_as_an_empty_battery(self):
        self.properties.return_value = {"Voltage": 12000}
        self.ioreg.return_value = completed(plistlib.dumps([BATTERY]))

        self.assertEqual(battery.read_battery_snapshot().percent, 55)

    def test_a_caller_with_its_own_command_keeps_it(self):
        runner = mock.Mock(return_value=completed(LID_OPEN))
        self.assertIs(lid_sleep.read_lid_closed(runner=runner), False)
        self.ioreg.return_value = completed(LID_OPEN)
        self.assertIs(lid_sleep.read_lid_closed(command=["other"]), False)
        runner.return_value = completed(plistlib.dumps([BATTERY]))
        self.assertEqual(battery.read_battery_snapshot(runner=runner).percent, 55)

        self.lid.assert_not_called()
        self.properties.assert_not_called()


if __name__ == "__main__":
    unittest.main()
