"""The status history keeps its newest rows once it is too large."""

import json

from sidepulse import audit


def test_a_full_history_keeps_only_whole_newest_rows(tmp_path, monkeypatch):
    monkeypatch.setattr(audit, "STATUS_HISTORY_CAP_BYTES", 1000)
    monkeypatch.setattr(audit, "STATUS_HISTORY_KEEP_BYTES", 500)
    history = tmp_path / "status-history.jsonl"
    history.write_text("".join(json.dumps({"row": row}) + "\n" for row in range(200)))

    audit.append_status_history_record({"row": 200}, path=history)

    rows = [json.loads(line)["row"] for line in history.read_text().splitlines()]
    assert history.stat().st_size <= 500
    assert rows == list(range(rows[0], 201))


def test_a_small_history_stays_as_it_is(tmp_path):
    history = tmp_path / "status-history.jsonl"
    history.write_text('{"row": 1}\n')

    audit.trim_status_history(history)

    assert history.read_text() == '{"row": 1}\n'
