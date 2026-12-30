use std::cmp::Reverse;
use std::collections::HashMap;

use sidepulse_core::{
    AgentMode, AgentStatus, MonitorSnapshot, collapsed, project_name, truncate_text,
};

use super::settings::MenuSettings;

const LIMIT: usize = 10;
const PROGRAM_ID_PREFIX: &str = "program:";
const REMOTE_HERDR: &str = "Herdr \u{b7} ";
const END_EVENTS: [&str; 2] = ["SessionEnd", "SessionClosed"];
const MESSAGE_LENGTH: usize = 120;

pub fn is_remote(status: &AgentStatus) -> bool {
    let origin = status.origin.as_deref().unwrap_or_default();
    origin.starts_with(REMOTE_HERDR)
}

fn is_herdr_scope(scope: &str) -> bool {
    let is_digest = |part: &str| {
        part.len() == 32
            && part
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    scope
        .strip_prefix("herdr-")
        .and_then(|digests| digests.split_once('-'))
        .is_some_and(|(server, terminal)| is_digest(server) && is_digest(terminal))
}

pub fn is_live_in_herdr(status: &AgentStatus) -> bool {
    let link = status.session_link.as_deref().unwrap_or_default();
    let scope = link
        .strip_prefix("sidepulse://sessions?")
        .and_then(|query| {
            query
                .split('&')
                .find_map(|part| part.strip_prefix("scope="))
        });
    !END_EVENTS.contains(&status.event_name.as_str()) && scope.is_some_and(is_herdr_scope)
}

pub fn normalized_origin(origin: Option<&str>) -> String {
    let origin = origin.unwrap_or_default().to_lowercase().replace('-', " ");
    origin.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn is_t3_origin(origin: Option<&str>) -> bool {
    let origin = normalized_origin(origin);
    let label = origin.split(" \u{b7} ").next().unwrap_or_default();
    label == "t3 code" || label.ends_with(" in t3 code")
}

fn filled(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

fn waiting_message(status: &AgentStatus) -> Option<&str> {
    filled(status.message.as_ref()).filter(|_| status.mode == AgentMode::WaitingForInput)
}

fn without_short_id<'a>(name: &'a str, session_id: Option<&str>) -> &'a str {
    let name = name.trim();
    if let Some(id) = session_id {
        let short: String = id.chars().take(8).collect();
        if let Some(rest) = name.strip_suffix(&format!(" ({short})")) {
            return rest.trim();
        }
    }
    let Some((rest, token)) = name
        .strip_suffix(')')
        .and_then(|name| name.rsplit_once(" ("))
    else {
        return name;
    };
    let is_id = (6..=12).contains(&token.chars().count())
        && token
            .chars()
            .all(|letter| letter.is_alphanumeric() || letter == '-');
    if is_id { rest.trim() } else { name }
}

pub fn title_and_project(status: &AgentStatus) -> (String, Option<String>) {
    let mut project = filled(status.cwd.as_ref()).and_then(project_name);
    let mut title = without_short_id(&status.display_name, filled(status.session_id.as_ref()));
    let own_project = project
        .as_ref()
        .and_then(|project| title.strip_prefix(&format!("{project}: ")));
    if let Some(rest) = own_project {
        title = rest;
    } else if status.t3_link.is_none()
        && !is_t3_origin(status.origin.as_deref())
        && let Some((prefix, rest)) = title.split_once(": ")
    {
        project.get_or_insert_with(|| prefix.to_owned());
        title = rest;
    }
    let is_same = |project: &String| collapsed(project) == collapsed(title);
    let project = project.filter(|project| !project.is_empty() && !is_same(project));
    let title = if title.is_empty() {
        &status.display_name
    } else {
        title
    };
    (title.to_owned(), project)
}

fn row_title(status: &AgentStatus, is_ambiguous: bool) -> String {
    let (mut title, project) = title_and_project(status);
    if let Some(message) = waiting_message(status) {
        let message: Vec<&str> = message.split_whitespace().collect();
        title = truncate_text(&message.join(" "), MESSAGE_LENGTH);
    }
    if is_ambiguous && let Some(id) = filled(status.session_id.as_ref()) {
        let id = id.strip_prefix(PROGRAM_ID_PREFIX).unwrap_or(id);
        let short: String = id.chars().take(8).collect();
        title = format!("{title} ({short})");
    }
    let host = status.origin.as_deref();
    let host = host.and_then(|origin| origin.strip_prefix(REMOTE_HERDR));
    let parts = [host.map(str::to_owned), Some(title), project];
    parts.into_iter().flatten().collect::<Vec<_>>().join("  ")
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub title: String,
    pub tooltip: Option<String>,
    pub status: AgentStatus,
}

type CoalesceKey<'a> = (bool, String, &'a str);

fn coalesce_key(status: &AgentStatus) -> Option<CoalesceKey<'_>> {
    if is_remote(status)
        && let Some(link) = filled(status.session_link.as_ref())
    {
        return Some((true, String::new(), link));
    }
    let id = filled(status.session_id.as_ref())?;
    Some((false, status.provider.to_lowercase(), id))
}

fn urgency(status: &AgentStatus) -> (u8, Reverse<i64>) {
    let updated_at = status.updated_at.timestamp_micros();
    (status.mode.priority(), Reverse(updated_at))
}

fn preference(status: &AgentStatus) -> (u8, bool, Reverse<i64>) {
    let (priority, updated_at) = urgency(status);
    (priority, status.agent_id.contains(":agent:"), updated_at)
}

fn coalesced<'a>(statuses: impl Iterator<Item = &'a AgentStatus>) -> Vec<&'a AgentStatus> {
    let mut places: HashMap<CoalesceKey, usize> = HashMap::new();
    let (mut named, mut nameless): (Vec<&AgentStatus>, Vec<&AgentStatus>) = Default::default();
    for status in statuses {
        let Some(key) = coalesce_key(status) else {
            nameless.push(status);
            continue;
        };
        match places.get(&key) {
            Some(place) if preference(status) < preference(named[*place]) => {
                named[*place] = status;
            }
            Some(_) => {}
            None => {
                places.insert(key, named.len());
                named.push(status);
            }
        }
    }
    named.extend(nameless);
    named
}

fn shown<'a>(
    snapshot: &'a MonitorSnapshot,
    settings: &'a MenuSettings,
) -> impl Iterator<Item = &'a AgentStatus> {
    let is_recent = |status: &AgentStatus| {
        status.age_seconds(snapshot.collected_at) <= settings.session_timeout_seconds
    };
    let current = snapshot.statuses.iter();
    let current =
        current.filter(move |status| status.mode != AgentMode::Completed || is_recent(status));
    let old = snapshot.stale_statuses.iter();
    let old = old.filter(move |status| status.mode == AgentMode::Completed && is_recent(status));
    current.chain(old).filter(|status| {
        !(settings.hides_ended_sessions && END_EVENTS.contains(&status.event_name.as_str()))
    })
}

pub fn session_rows(
    snapshot: &MonitorSnapshot,
    settings: &MenuSettings,
    are_remote: bool,
) -> Vec<SessionRow> {
    let statuses = shown(snapshot, settings).filter(|status| is_remote(status) == are_remote);
    let mut statuses = coalesced(statuses);
    statuses.sort_by_key(|status| urgency(status));
    statuses.truncate(LIMIT);
    let key = |status: &AgentStatus| {
        let title = collapsed(&row_title(status, false));
        (status.provider.to_lowercase(), title)
    };
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    for status in &statuses {
        *counts.entry(key(status)).or_default() += 1;
    }
    statuses
        .into_iter()
        .map(|status| {
            let message = waiting_message(status)
                .map(|message| format!("{}\n{message}", title_and_project(status).0));
            let hint = are_remote.then(|| "Open this session in Herdr.".to_owned());
            SessionRow {
                title: row_title(status, counts[&key(status)] > 1),
                tooltip: message.or(hint),
                status: status.clone(),
            }
        })
        .collect()
}
