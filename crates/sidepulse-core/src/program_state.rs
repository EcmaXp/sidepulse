use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use crate::names::{display_name, project_name};
use crate::program_update::{
    Context, MAX_WAIT_MESSAGE_BYTES, State, Status, StatusError, StatusResult, Update, check_size,
    filled, hex_digest, hook_scope, identifier, integer, is_blocked_kind, is_herdr_scope,
    is_integrated_session, text, validate_context, validate_update,
};
use crate::{AgentMode, AgentStatus};

const MAX_SESSIONS: usize = 64;
const MAX_CLOSED_SESSIONS: usize = 10;
const MAX_CODEX_CALLS: usize = 4096;
const DONE_EXPIRES_MS: u64 = 1_200_000;
const HERDR_EVENT: &str = "HerdrStatus";
const TERMINAL_EVENT: &str = "TerminalOSC";
const SESSION_CLOSED_EVENT: &str = "SessionClosed";
const T3_TITLE_SOURCE: &str = "t3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub unix_ms: u64,
    pub monotonic: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ack {
    pub seq: u64,
    pub revision: u64,
}

impl Ack {
    pub fn to_json(self) -> Value {
        json!({"ok": true, "seq": self.seq, "revision": self.revision})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ToolWait {
    deadline: Duration,
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CodexCall {
    session: String,
    turn: String,
    command: String,
    call: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub scope: String,
    pub seq: u64,
    pub updated_at: u64,
    pub session: String,
    pub turn: String,
    pub call: String,
}

#[derive(Debug, Clone)]
struct Session {
    update: Update,
    awaiting_activity: bool,
    waiting_tool: Option<String>,
    wait: Option<ToolWait>,
    approval: Option<CodexCall>,
}

impl Session {
    fn state(&self) -> State {
        self.update.status.state
    }

    fn is_expired(&self, now: u64) -> bool {
        self.state() == State::Done && now.saturating_sub(self.update.updated_at) > DONE_EXPIRES_MS
    }
}

struct Receipt {
    id: String,
    report: Value,
    ack: Ack,
}

pub struct ProgramState {
    publisher: String,
    sessions: Vec<Session>,
    closed: Vec<Session>,
    sequences: Vec<(String, u64)>,
    suppressed: HashSet<String>,
    receipts: VecDeque<Receipt>,
    codex_calls: VecDeque<CodexCall>,
    revision: u64,
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

fn agent_of(update: &Update) -> (Option<&str>, Option<&str>) {
    let provider = update
        .filled("provider")
        .or(update.status.app.as_deref())
        .map(|provider| match provider {
            "claude-code" => "claude",
            provider => provider,
        });
    (provider, update.filled("session_id"))
}

fn is_same_pane_agent(previous: &Update, update: &Update) -> bool {
    let is_compatible = |left: Option<&str>, right: Option<&str>| match (left, right) {
        (Some(left), Some(right)) => left == right,
        _ => true,
    };
    let (old_provider, old_session) = agent_of(previous);
    let (provider, session) = agent_of(update);
    is_compatible(old_provider, provider) && is_compatible(old_session, session)
}

fn is_ignored_in_pane(previous: &Session, update: &Update) -> bool {
    if previous.awaiting_activity && update.status.state != State::Idle {
        return false;
    }
    let old = &previous.update;
    let old_source = old.context("event_name");
    match update.context("event_name") {
        Some(HERDR_EVENT) if old_source != Some(HERDR_EVENT) => true,
        Some(HERDR_EVENT) => {
            old.status == update.status
                && old.context("session_id") == update.context("session_id")
                && ["provider", "cwd", "title", "origin"]
                    .into_iter()
                    .filter(|field| update.context(field).is_some())
                    .all(|field| old.context(field) == update.context(field))
        }
        Some(TERMINAL_EVENT) => !matches!(old_source, Some(HERDR_EVENT | TERMINAL_EVENT)),
        _ => false,
    }
}

fn is_held_by_question(guard: &Value, previous: &Session, update: &Update) -> bool {
    if !guard.is_object() || previous.update.status.kind.as_deref() != Some("question") {
        return false;
    }
    let is_same_tool = match (&guard["tool"], previous.update.context("tool_name")) {
        (Value::Null, None) => true,
        (Value::String(tool), Some(waiting)) => tool == waiting,
        _ => false,
    };
    let agent = update.context("agent_id");
    let is_other_agent = agent.is_some() && previous.update.context("agent_id") != agent;
    is_same_tool && (guard["release"] != true || is_other_agent)
}

fn merged_context(update: &Update, previous: Option<&Session>) -> Option<Context> {
    let mut context = update.context.clone()?;
    if update.status.state == State::Clear {
        return Some(context);
    }
    let empty = Context::new();
    let old = previous
        .and_then(|session| session.update.context.as_ref())
        .unwrap_or(&empty);
    if filled(old, "t3_link").is_some() {
        if let Some(origin) = filled(old, "origin")
            && !context.contains_key("t3_link")
        {
            context.insert("origin".into(), origin.into());
        }
        if let Some(session_id) = filled(old, "session_id") {
            context
                .entry("session_id".into())
                .or_insert_with(|| session_id.into());
        }
    }
    let source = context.get("title_source").map(String::as_str);
    let old_source = old.get("title_source").map(String::as_str);
    let is_t3_title_lost = old_source == Some(T3_TITLE_SOURCE) && source != Some(T3_TITLE_SOURCE);
    let is_weaker_title = !matches!(source, Some("session" | T3_TITLE_SOURCE)) || is_t3_title_lost;
    if let Some(title) = filled(old, "title")
        && is_weaker_title
    {
        context.insert("title".into(), title.into());
        if old_source == Some(T3_TITLE_SOURCE) {
            context.insert("title_source".into(), T3_TITLE_SOURCE.into());
        }
    }
    let mut inherited = vec!["cwd", "origin", "title", "t3_link"];
    if is_herdr_scope(&update.scope)
        && context.get("event_name").map(String::as_str) == Some(TERMINAL_EVENT)
    {
        inherited.extend(["provider", "session_id"]);
    }
    for field in inherited {
        if let Some(value) = old.get(field) {
            context.entry(field.into()).or_insert_with(|| value.clone());
        }
    }
    let title = filled(&context, "title");
    let cwd = filled(&context, "cwd");
    if title.is_some() || cwd.is_some() {
        let id = filled(&context, "agent_id")
            .or(filled(&context, "session_id"))
            .unwrap_or_default();
        let short_id: String = id.chars().take(8).collect();
        let name = display_name(
            cwd.and_then(project_name).as_deref(),
            title,
            &short_id,
            filled(&context, "display_name").unwrap_or_default(),
        );
        context.insert("display_name".into(), name);
    }
    Some(context)
}

fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn python_json_string(text: &str) -> String {
    let mut encoded = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            ' '..='~' => encoded.push(ch),
            _ => {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    encoded.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    encoded.push('"');
    encoded
}

impl ProgramState {
    pub fn new(publisher: impl Into<String>) -> Self {
        Self {
            publisher: publisher.into(),
            sessions: Vec::new(),
            closed: Vec::new(),
            sequences: Vec::new(),
            suppressed: HashSet::new(),
            receipts: VecDeque::new(),
            codex_calls: VecDeque::new(),
            revision: 0,
        }
    }

    pub fn publisher(&self) -> &str {
        &self.publisher
    }

    pub fn needs_attention(&self) -> bool {
        self.sessions
            .iter()
            .any(|session| session.wait.is_some() || session.approval.is_some())
    }

    fn session(&self, scope: &str) -> Option<&Session> {
        self.sessions
            .iter()
            .find(|session| session.update.scope == scope)
    }

    fn sequence(&self, scope: &str) -> u64 {
        self.sequences
            .iter()
            .find(|(known, _)| known == scope)
            .map_or(0, |(_, seq)| *seq)
    }

    fn scope_of_thread(&self, scope: String, context: &Context) -> String {
        let provider = context.get("provider").map(String::as_str);
        let session_id = context.get("session_id").map(String::as_str);
        let link = filled(context, "t3_link");
        let is_hook_scope = provider
            .zip(session_id)
            .is_some_and(|(provider, session_id)| scope == hook_scope(provider, session_id));
        if link.is_none() && !is_hook_scope {
            return scope;
        }
        self.sessions
            .iter()
            .map(|session| &session.update)
            .find(|row| {
                row.context("provider") == provider
                    && row.filled("t3_link").is_some_and(|known| match link {
                        Some(link) => known == link,
                        None => row.context("session_id") == session_id,
                    })
            })
            .map_or(scope, |row| row.scope.clone())
    }

    pub fn submit(&mut self, report: &Value, at: Moment) -> StatusResult<Ack> {
        if !report.is_object() {
            return Err(StatusError::new("Report must be an object"));
        }
        if report["type"] != "program_status" {
            return Err(StatusError::new("Unsupported message type"));
        }
        check_size(report)?;
        let guard_kind = report["unless_kind"].as_str();
        if report.get("unless_kind").is_some() && !guard_kind.is_some_and(is_blocked_kind) {
            return Err(StatusError::new("Unknown blocked kind guard"));
        }
        let receipt = match &report["request_id"] {
            Value::Null => None,
            id => Some(identifier(id, "request_id")?),
        };
        if let Some(known) = receipt
            .as_ref()
            .and_then(|id| self.receipts.iter().find(|known| known.id == *id))
        {
            if known.report != *report {
                return Err(StatusError::new("request_id reused for a different report"));
            }
            return Ok(known.ack);
        }

        let mut scope = identifier(&report["scope"], "scope")?;
        if self.session(&scope).is_none()
            && let Some(context) = report.get("context")
        {
            scope = self.scope_of_thread(scope, &validate_context(context)?);
        }
        let is_suppressed = report["_hook_suppressed"] == true || self.suppressed.contains(&scope);
        let update = self.next_update(report, &scope, is_suppressed, at)?;
        if !self.is_ignored(report, guard_kind, &update, at) {
            let is_next = report
                .get("seq")
                .is_none_or(|seq| seq.as_u64() == Some(update.seq));
            if !is_next {
                return Err(StatusError::new(
                    "Sequence gap or duplicate; submit without seq locally",
                ));
            }
            let session = self.accounted(report, update, at)?;
            self.apply(session);
            if is_suppressed {
                self.suppressed.insert(scope.clone());
            }
            self.revision += 1;
        }
        let ack = Ack {
            seq: self.sequence(&scope),
            revision: self.revision,
        };
        if let Some(id) = receipt {
            self.receipts.push_back(Receipt {
                id,
                report: report.clone(),
                ack,
            });
            if self.receipts.len() > MAX_SESSIONS {
                self.receipts.pop_front();
            }
        }
        Ok(ack)
    }

    fn next_update(
        &self,
        report: &Value,
        scope: &str,
        is_suppressed: bool,
        at: Moment,
    ) -> StatusResult<Update> {
        let mut value = report.clone();
        value["publisher"] = self.publisher.as_str().into();
        value["scope"] = scope.into();
        value["seq"] = (self.sequence(scope) + 1).into();
        value["updated_at"] = at.unix_ms.into();
        if is_suppressed {
            value["status"] = json!({"state": "clear"});
        }
        validate_update(&value)
    }

    fn previous(&self, update: &Update) -> Option<&Session> {
        self.session(&update.scope).filter(|previous| {
            !is_herdr_scope(&update.scope) || is_same_pane_agent(&previous.update, update)
        })
    }

    fn is_ignored(
        &self,
        report: &Value,
        guard_kind: Option<&str>,
        update: &Update,
        at: Moment,
    ) -> bool {
        let is_pane = is_herdr_scope(&update.scope);
        if is_pane
            && report["_hook_scope"]
                .as_str()
                .is_some_and(|scope| self.suppressed.contains(scope))
        {
            return true;
        }
        let Some(previous) = self.previous(update) else {
            return false;
        };
        let is_idle_resume = report["_idle_resume"] == true && update.status.state == State::Idle;
        let is_late_notice = report["unless_state"] == "done"
            && previous.state() == State::Done
            && !previous.is_expired(at.unix_ms);
        let is_late_resume = is_idle_resume
            && update.context("event_name") == Some("SessionStart")
            && matches!(
                previous.state(),
                State::Working | State::Blocked | State::Error
            );
        let finished = &report["_finished_tool"];
        let is_other_tool = is_truthy(finished)
            && previous
                .waiting_tool
                .as_ref()
                .is_some_and(|waiting| finished.as_str() != Some(waiting));
        let is_kept_wait = previous.state() == State::Blocked
            && (guard_kind.is_some() && previous.update.status.kind.as_deref() == guard_kind
                || is_held_by_question(&report["_question_guard"], previous, update));
        let is_kept_pane =
            is_pane && !previous.is_expired(at.unix_ms) && is_ignored_in_pane(previous, update);
        is_late_notice || is_late_resume || is_other_tool || is_kept_wait || is_kept_pane
    }

    fn accounted(
        &mut self,
        report: &Value,
        mut update: Update,
        at: Moment,
    ) -> StatusResult<Session> {
        let event = update.context("event_name");
        let previous = self.previous(&update);
        let was_awaiting = previous.is_some_and(|previous| previous.awaiting_activity);
        let is_first_pane_report =
            is_herdr_scope(&update.scope) && event == Some(HERDR_EVENT) && previous.is_none();
        let is_idle = update.status.state == State::Idle;
        let awaiting_activity = is_idle
            && (report["_idle_resume"] == true
                || is_first_pane_report
                || (was_awaiting && event != Some("SessionStart")));
        if !awaiting_activity
            && was_awaiting
            && event == Some("SessionEnd")
            && update.status.state == State::Done
        {
            update.status = Status::bare(State::Clear);
        }
        let tool_wait = &report["_tool_wait"];
        let mut waiting_tool = None;
        let mut wait = None;
        if tool_wait.is_object() && update.status.state == State::Working {
            waiting_tool = Some(identifier(&tool_wait["call"], "tool call")?);
            let seconds = integer(&tool_wait["seconds"], "seconds", 1)?;
            wait = Some(ToolWait {
                deadline: at.monotonic.saturating_add(Duration::from_secs(seconds)),
                message: text(&tool_wait["message"], MAX_WAIT_MESSAGE_BYTES, "message")?,
            });
        }
        let approval = self.observe_codex_call(report, &update);
        Ok(Session {
            update,
            awaiting_activity,
            waiting_tool,
            wait,
            approval,
        })
    }

    fn observe_codex_call(&mut self, report: &Value, update: &Update) -> Option<CodexCall> {
        if update.context("provider") != Some("codex") {
            return None;
        }
        let identity = &report["_codex_command"];
        let named = |key: &str| identity[key].as_str().filter(|value| !value.is_empty());
        let session = update.filled("session_id")?;
        let (turn, command) = (named("turn")?, named("command")?);
        let is_same_command = |known: &CodexCall| {
            known.session == session && known.turn == turn && known.command == command
        };
        match update.context("event_name")? {
            "PreToolUse" => {
                let call = CodexCall {
                    session: session.into(),
                    turn: turn.into(),
                    command: command.into(),
                    call: named("call")?.into(),
                };
                if !self.codex_calls.contains(&call) {
                    self.codex_calls.push_back(call);
                }
                if self.codex_calls.len() > MAX_CODEX_CALLS {
                    self.codex_calls.pop_front();
                }
                None
            }
            "PostToolUse" => {
                let call = identity["call"].as_str()?;
                self.codex_calls
                    .retain(|known| !(is_same_command(known) && known.call == call));
                None
            }
            "PermissionRequest" if update.status.kind.as_deref() == Some("permission") => {
                let mut candidates = self
                    .codex_calls
                    .iter()
                    .filter(|known| is_same_command(known));
                let candidate = candidates.next()?;
                candidates.next().is_none().then(|| candidate.clone())
            }
            _ => None,
        }
    }

    fn apply(&mut self, mut session: Session) {
        let scope = session.update.scope.clone();
        let current = self
            .sessions
            .iter()
            .position(|known| known.update.scope == scope)
            .map(|index| self.sessions.remove(index));
        let previous = current.as_ref().filter(|previous| {
            !previous.is_expired(session.update.updated_at)
                && (!is_herdr_scope(&scope)
                    || is_same_pane_agent(&previous.update, &session.update))
        });
        session.update.context = merged_context(&session.update, previous);
        self.sequences.retain(|(known, _)| *known != scope);
        self.sequences.push((scope.clone(), session.update.seq));
        if session.state() != State::Clear {
            self.closed.retain(|closed| closed.update.scope != scope);
            self.sessions.push(session);
        } else if session.update.context("event_name") == Some(SESSION_CLOSED_EVENT) {
            if let Some(current) = current.filter(|current| !current.awaiting_activity) {
                self.keep_closed(current, &session.update);
            }
        } else {
            self.closed.retain(|closed| closed.update.scope != scope);
        }
        self.forget_oldest();
    }

    fn keep_closed(&mut self, mut session: Session, update: &Update) {
        session.update.updated_at = update.updated_at;
        session.update.seq = update.seq;
        session.update.status = Status {
            app: session.update.status.app.take(),
            title: session.update.status.title.take(),
            ..Status::bare(State::Done)
        };
        session
            .update
            .context
            .get_or_insert_default()
            .insert("event_name".into(), SESSION_CLOSED_EVENT.into());
        self.closed
            .retain(|closed| closed.update.scope != session.update.scope);
        self.closed.push(session);
        if self.closed.len() > MAX_CLOSED_SESSIONS
            && let Some(oldest) =
                (0..self.closed.len()).min_by_key(|index| self.closed[*index].update.updated_at)
        {
            self.closed.remove(oldest);
        }
    }

    fn forget_oldest(&mut self) {
        if self.sessions.len() > MAX_SESSIONS {
            self.sessions.remove(0);
        }
        if self.sequences.len() > MAX_SESSIONS * 2 {
            let (oldest, _) = self.sequences.remove(0);
            self.sessions
                .retain(|session| session.update.scope != oldest);
            self.suppressed.remove(&oldest);
        }
    }

    pub fn check_tool_waits(&mut self, now: Duration) {
        let due: Vec<_> = self
            .sessions
            .iter()
            .filter(|session| {
                session
                    .wait
                    .as_ref()
                    .is_some_and(|wait| now >= wait.deadline)
            })
            .cloned()
            .collect();
        for mut session in due {
            let message = session.wait.take().map(|wait| wait.message);
            let status = &mut session.update.status;
            status.state = State::Blocked;
            status.kind = Some("question".into());
            status.msg = message;
            session
                .update
                .context
                .get_or_insert_default()
                .insert("mode".into(), "waiting_for_input".into());
            session.update.seq += 1;
            self.apply(session);
            self.revision += 1;
        }
    }

    pub fn pending_approvals(&self) -> Vec<PendingApproval> {
        self.sessions
            .iter()
            .filter_map(|session| {
                let approval = session.approval.as_ref()?;
                Some(PendingApproval {
                    scope: session.update.scope.clone(),
                    seq: session.update.seq,
                    updated_at: session.update.updated_at,
                    session: approval.session.clone(),
                    turn: approval.turn.clone(),
                    call: approval.call.clone(),
                })
            })
            .collect()
    }

    pub fn resolve_approval(
        &mut self,
        pending: &PendingApproval,
        is_approved: bool,
        at: Moment,
    ) -> StatusResult<()> {
        let Some(update) = self
            .session(&pending.scope)
            .map(|session| &session.update)
            .filter(|update| update.seq == pending.seq)
        else {
            return Ok(());
        };
        let status = Status {
            title: update.status.title.clone(),
            app: update.status.app.clone(),
            progress: update.status.progress,
            ..Status::bare(State::Working)
        };
        let mut context = update.context.clone().unwrap_or_default();
        let mode = if is_approved {
            "tool_running"
        } else {
            "working"
        };
        context.insert("mode".into(), mode.into());
        context.insert("event_name".into(), "PermissionResolved".into());
        let report = json!({
            "v": 1,
            "type": "program_status",
            "scope": pending.scope,
            "status": status,
            "context": context,
        });
        self.submit(&report, at).map(drop)
    }

    fn identity(&self, scope: &str) -> String {
        let key = format!(
            "[\"local\", {}, {}]",
            python_json_string(&self.publisher),
            python_json_string(scope)
        );
        format!("program:{}", hex_digest(key.as_bytes()))
    }

    pub fn statuses(&self, inactive_before_ms: f64) -> Vec<AgentStatus> {
        let mut rows: Vec<_> = self
            .closed
            .iter()
            .filter(|closed| self.session(&closed.update.scope).is_none())
            .chain(&self.sessions)
            .filter(|session| {
                let update = &session.update;
                let is_quiet = (update.updated_at as f64) < inactive_before_ms
                    && session.state() != State::Done;
                let is_integrated = update
                    .context
                    .as_ref()
                    .map_or(is_herdr_scope(&update.scope), |context| {
                        is_integrated_session(&update.scope, context)
                    });
                !(is_quiet && is_integrated)
            })
            .collect();
        rows.sort_by(|left, right| left.update.scope.cmp(&right.update.scope));
        rows.into_iter()
            .map(|session| self.agent_status(session))
            .collect()
    }

    fn agent_status(&self, session: &Session) -> AgentStatus {
        let update = &session.update;
        let status = &update.status;
        let owned = |value: Option<&str>| value.map(str::to_owned);
        let mode = match (status.state, update.context("mode")) {
            (State::Working, Some("tool_running")) => AgentMode::ToolRunning,
            (State::Working, Some("long_task_progress")) => AgentMode::LongTaskProgress,
            (State::Working, _) => AgentMode::Working,
            (State::Blocked, _) => AgentMode::WaitingForInput,
            (State::Done, _) => AgentMode::Completed,
            (State::Error, _) => AgentMode::BlockedError,
            (State::Idle | State::Clear, _) => AgentMode::IdleReady,
        };
        let app = status.app.as_deref();
        let identity = self.identity(&update.scope);
        let t3_link = owned(update.context("t3_link"));
        let is_named = update.context("session_id").is_some() || t3_link.is_some();
        let session_id = if is_named {
            owned(update.context("session_id"))
        } else {
            Some(identity.clone())
        };
        AgentStatus {
            provider: update
                .filled("provider")
                .or(app)
                .unwrap_or("program")
                .into(),
            agent_id: identity,
            display_name: update
                .filled("display_name")
                .or(status.title.as_deref().filter(|title| !title.is_empty()))
                .or(app)
                .unwrap_or(&update.scope)
                .into(),
            mode,
            updated_at: i64::try_from(update.updated_at)
                .ok()
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .unwrap_or_default(),
            event_name: update
                .filled("event_name")
                .unwrap_or("ProgramStatus")
                .into(),
            session_id,
            cwd: owned(update.context("cwd")),
            tool_name: owned(update.context("tool_name")),
            message: status.msg.clone(),
            origin: Some(update.filled("origin").unwrap_or("local").into()),
            stale: session.awaiting_activity
                || update.context("event_name") == Some(SESSION_CLOSED_EVENT),
            seq: Some(update.seq),
            session_link: Some(format!(
                "sidepulse://sessions?publisher={}&scope={}",
                percent_encoded(&self.publisher),
                percent_encoded(&update.scope)
            )),
            t3_link,
        }
    }
}
