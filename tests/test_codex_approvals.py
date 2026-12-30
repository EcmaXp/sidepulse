import hashlib
import json
import sqlite3

import pytest

from sidepulse.codex_approvals import CodexApprovals
from sidepulse.program_adapter import hook_report
from sidepulse.program_status import ProgramState


@pytest.fixture
def runtime(tmp_path):
    state = ProgramState(publisher='test')
    state.codex_approvals = CodexApprovals(tmp_path)
    db = sqlite3.connect(tmp_path / 'logs_2.sqlite')
    db.execute('CREATE TABLE logs (id INTEGER PRIMARY KEY, ts INTEGER, ts_nanos INTEGER, '
               'thread_id TEXT, target TEXT, feedback_log_body TEXT)')
    yield state, db
    db.close()
    state.close()


def emit(state, event, call=None, command='sleep 60', turn='turn', session='session', tool='Bash', at=100_000):
    payload = {'hook_event_name': event, 'tool_name': tool, 'session_id': session,
               'turn_id': turn, 'tool_input': {'command': command}}
    if event == 'PermissionRequest':
        payload['tool_input']['description'] = 'Approval reason is not part of command identity'
    if call is not None:
        payload['tool_use_id'] = call
    line = {'logged_at': '2027-01-04T12:00:00+00:00', 'event': payload}
    state.submit(hook_report('codex', line), observed_at=at)


def decision(db, call='call', turn='turn', session='session', value='approved', seconds=101):
    db.execute('INSERT INTO logs(ts,ts_nanos,thread_id,target,feedback_log_body) VALUES(?,?,?,?,?)',
               (seconds, 0, session, 'codex_core::session::handlers',
                f'op=ExecApproval {{ id: "{call}", turn_id: Some("{turn}"), decision: {value} }}'))
    db.commit()


@pytest.mark.parametrize('value,mode', [('approved', 'tool_running'),
                                     ('approved_for_session', 'tool_running'),
                                     ('approved_with_amendment', 'tool_running'),
                                     ('denied', 'working'), ('abort', 'working')])
def test_resolved_permission_changes_before_tool_finishes_and_forwards(runtime, value, mode):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'
    decision(db, value=value)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == mode
    assert state.statuses()[0].event_name == 'PermissionResolved'
    receiver = ProgramState(publisher='receiver')
    try:
        for _, update in state.pending_events('phone'):
            assert not any(key.startswith('_codex') for key in update)
            receiver.receive_update('desktop', update)
        assert receiver.statuses()[0].mode.value == mode
    finally:
        receiver.close()
    previous = state.pending_events('phone')
    state.codex_approvals.poll(state)
    assert state.pending_events('phone') == previous
    state.submit(hook_report('codex', {'hook_event_name': 'PostToolUse', 'session_id': 'session',
                                      'tool_name': 'Bash', 'tool_use_id': 'call'}))
    assert state.statuses()[0].mode.value == 'working'


@pytest.mark.parametrize('logged', [True, False])
def test_report_carries_only_the_hash_of_the_command(logged):
    payload = {'hook_event_name': 'PreToolUse', 'tool_name': 'Bash', 'session_id': 's', 'turn_id': 't',
               'tool_use_id': 'call', 'tool_input': {'command': f'echo secret-word {chr(0xD83D)}'}}
    report = hook_report('codex', {'event': payload} if logged else payload)
    digest = hashlib.sha256(b'echo secret-word ?').hexdigest()
    assert report['_codex_command'] == {'turn': 't', 'command': digest, 'call': 'call'}
    assert 'secret-word' not in json.dumps(report)


def test_decision_of_a_finished_call_never_clears_the_next_wait_for_the_same_command(runtime):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    decision(db, seconds=10**10)
    state.codex_approvals.poll(state)
    for event, call in (('PostToolUse', 'call'), ('PreToolUse', 'next'), ('PermissionRequest', None)):
        emit(state, event, call, at=None)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'
    decision(db, call='next', seconds=10**10)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'tool_running'


@pytest.mark.parametrize('fields', [{'call': 'other'}, {'turn': 'other'}, {'session': 'other'},
                                  {'seconds': 99}, {'value': 'unknown'},
                                  {'value': 'approved_with_amendment_of_tomorrow'},
                                  {'value': 'approved_with_amendment { proposed_execpolicy_amendment: ["ls"] }'}])
def test_unrelated_old_or_unknown_decisions_leave_wait(runtime, fields):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    decision(db, **fields)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'


@pytest.mark.parametrize('event,mode', [('Stop', 'completed'), ('Interrupt', 'idle_ready'),
                                     ('PostToolUse', 'working')])
def test_later_hooks_win(runtime, event, mode):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    emit(state, event, 'call')
    decision(db)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == mode


def test_parallel_command_matches_and_cannot_clear_newer_permission(runtime):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PreToolUse', 'other', command='other command')
    emit(state, 'PermissionRequest')
    emit(state, 'PermissionRequest', command='other command')
    decision(db)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'
    decision(db, call='other')
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'tool_running'


def test_question_is_not_cleared_by_command_approval(runtime):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    emit(state, 'PreToolUse', tool='request_user_input_async')
    decision(db)
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'


@pytest.mark.parametrize('pre_calls', [[], ['one', 'two']])
def test_missing_or_ambiguous_invocation_falls_back_to_hooks(runtime, pre_calls):
    state, db = runtime
    for call in pre_calls:
        emit(state, 'PreToolUse', call)
    emit(state, 'PermissionRequest')
    decision(db, call='one')
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'


def test_missing_or_changed_database_does_not_break_monitoring(runtime):
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    db.execute('DROP TABLE logs')
    db.commit()
    state.codex_approvals.poll(state)
    assert state.statuses()[0].mode.value == 'waiting_for_input'


def test_question_arriving_during_database_read_wins(runtime, monkeypatch):
    from sidepulse import codex_approvals
    state, db = runtime
    emit(state, 'PreToolUse', 'call')
    emit(state, 'PermissionRequest')
    decision(db)
    pattern = codex_approvals.DECISION

    class ConcurrentQuestion:
        def search(self, body):
            emit(state, 'PreToolUse', tool='request_user_input_async')
            return pattern.search(body)

    monkeypatch.setattr(codex_approvals, 'DECISION', ConcurrentQuestion())
    state.codex_approvals.poll(state)
    row, = state.statuses()
    assert row.mode.value == 'waiting_for_input'
    assert row.tool_name == 'request_user_input_async'
