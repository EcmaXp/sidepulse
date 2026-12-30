"""One session at work keeps the Mac awake while another one waits."""

import unittest
from datetime import datetime, timedelta, timezone
from unittest import mock

from sidepulse import daemon_runtime, program_adapter, program_presentation, program_status


class AwakeWhileWorking(unittest.TestCase):
    def test_a_session_at_work_keeps_the_mac_awake_while_another_one_waits(
        self,
    ) -> None:
        start = datetime(2026, 12, 29, tzinfo=timezone.utc)
        now = start

        class Clock(datetime):
            @classmethod
            def now(cls, tz=None):
                return cls.fromtimestamp(now.timestamp(), tz)

        state = program_status.ProgramState(
            publisher="00000000-0000-0000-0000-000000000000"
        )
        runtime = mock.MagicMock(
            is_mac=True,
            device_events=None,
            next_pro_keepalive=float("inf"),
            next_lid_poll=float("inf"),
            next_sleep_poll=float("inf"),
            next_history_sample=float("inf"),
            agent_awake_last_mode=None,
            agent_awake_grace_until_monotonic=None,
        )
        runtime.keep_awake.grace_seconds = 300.0

        def send(session: str, event: str, **more: object) -> None:
            row = {
                "hook_event_name": event,
                "session_id": session,
                "cwd": f"/w/{session}",
                "logged_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
                **more,
            }
            state.submit(program_adapter.hook_report("claude", row))

        def held_at(minute: int) -> bool:
            snapshot = program_presentation.ProgramMonitor(state).snapshot()
            self.assertEqual(snapshot.aggregate.mode.value, "waiting_for_input")
            runtime.service.monitor.snapshot.return_value = snapshot
            with (
                mock.patch.object(daemon_runtime, "discover_devices", return_value=[]),
                mock.patch.object(
                    daemon_runtime.time, "monotonic", return_value=1000.0 + minute * 60
                ),
            ):
                daemon_runtime.DaemonRuntime.poll(runtime)
                mode = runtime.sync_keep_awake.call_args.args[0]
                return daemon_runtime.DaemonRuntime.update_agent_awake_request(
                    runtime, mode
                )

        with (
            mock.patch.object(program_status, "datetime", Clock),
            mock.patch("datetime.datetime", Clock),
        ):
            send("asks", "UserPromptSubmit", prompt="x")
            send("works", "UserPromptSubmit", prompt="y")
            send("asks", "Stop", last_assistant_message="Should I commit it?")
            held = []
            for minute in range(50):
                now = start + timedelta(minutes=minute)
                send("works", "PreToolUse", tool_name="Bash", tool_use_id=f"t{minute}")
                held.append(held_at(minute))
            self.assertEqual(held, [True] * 50)
            send("works", "Stop", last_assistant_message="Done.")
            self.assertEqual([held_at(50), held_at(56)], [True, False])
