use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::mode::mode_of_event;
use crate::origin::provider_label;
use crate::{AgentStatus, HookEvent, display_name, project_name, truncate_text};

const PREDICTION_PROMPT: &str = "This is an app-generated request for a suggested next user message. The user did not write this message.";
const INTERNAL_PROMPTS: [&str; 2] = [
    "generate 0 to 3 hyperpersonalized suggestions",
    "you are an expert at upholding safety and compliance standards",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JunieSession {
    pub title: Option<String>,
    pub project_dir: Option<String>,
}

pub trait SessionFacts {
    fn codex_title(&self, session_id: &str) -> Option<String>;
    fn junie_session(&self, session_id: &str) -> Option<JunieSession>;
    fn is_plan_review_pending(&self, event: &HookEvent) -> bool;
    fn is_memory_consolidation(&self, event: &HookEvent) -> bool;
}

pub(crate) struct Metadata {
    pub cwd: Option<String>,
    pub session_title: Option<String>,
    pub title: Option<String>,
}

impl Metadata {
    pub fn of(event: &HookEvent, facts: &dyn SessionFacts) -> Self {
        let session = event.session_id.as_deref();
        let junie = session
            .filter(|_| event.provider == "junie")
            .and_then(|id| facts.junie_session(id))
            .unwrap_or_default();
        let project_path = event.raw["project_path"]
            .as_str()
            .filter(|path| event.provider == "junie" && !path.is_empty());
        let session_title = session
            .filter(|_| event.provider == "codex")
            .and_then(|id| facts.codex_title(id))
            .or(junie.title);
        Self {
            cwd: project_path
                .map(str::to_owned)
                .or(junie.project_dir)
                .or_else(|| event.cwd.clone()),
            title: session_title.clone().or_else(|| prompt_title(event)),
            session_title,
        }
    }
}

fn prompt_title(event: &HookEvent) -> Option<String> {
    let is_prompt = matches!(
        event.event_name.as_str(),
        "UserPromptSubmit" | "PreInvocation"
    );
    let prompt = event.raw["prompt"].as_str().filter(|_| is_prompt)?;
    summarized_prompt(prompt)
}

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).unwrap());
    };
}

pattern!(REQUEST, r"(?is)##\s+My request for [^:\n]+:\s*(.*)");
pattern!(CODE_BLOCK, r"(?s)```.*?```");
pattern!(INLINE_CODE, r"`([^`]+)`");
pattern!(
    QUOTED_PATH,
    r#"'(?:~|/Users|/var|/private|/tmp)[^'"]+'|"(?:~|/Users|/var|/private|/tmp)[^'"]+""#
);
pattern!(PATH, r#"(?:~|/Users|/var|/private|/tmp)/[^\s,;)'"`]+"#);
pattern!(TAG, r"<[^>]+>");
pattern!(HEADING, r"#+\s*");
pattern!(SPACE, r"\s+");

fn summarized_prompt(prompt: &str) -> Option<String> {
    let text = prompt.trim();
    if text.is_empty() || text.starts_with("<task-notification>") {
        return None;
    }
    let text = REQUEST
        .captures(text)
        .and_then(|found| found.get(1))
        .map_or(text, |request| request.as_str());
    let text = CODE_BLOCK.replace_all(text, " ");
    let text = INLINE_CODE.replace_all(&text, "$1");
    let text = QUOTED_PATH.replace_all(&text, |found: &Captures<'_>| {
        let quote = &found[0][..1];
        format!("{quote}...{quote}")
    });
    let text = PATH.replace_all(&text, "...");
    let text = TAG.replace_all(&text, " ");
    let text = HEADING.replace_all(&text, " ");
    let text = SPACE.replace_all(&text, " ");
    let text = text.trim_matches([' ', '-', ':', '\n', '\t']);
    (!text.is_empty()).then(|| truncate_text(text, 72))
}

pub(crate) fn is_internal(
    event: &HookEvent,
    metadata: &Metadata,
    facts: &dyn SessionFacts,
) -> bool {
    if event.provider != "codex" {
        return false;
    }
    let prompt = event.raw["prompt"].as_str();
    let is_prediction = event.event_name == "UserPromptSubmit"
        && event.raw["transcript_path"].is_null()
        && prompt.is_some_and(|prompt| prompt.split('\n').next() == Some(PREDICTION_PROMPT));
    if is_prediction || facts.is_memory_consolidation(event) {
        return true;
    }
    let text = [
        metadata.title.as_deref(),
        prompt,
        event.raw["message"].as_str(),
        event.raw["last_assistant_message"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase();
    INTERNAL_PROMPTS.iter().any(|prompt| text.contains(prompt))
}

fn name_of_status(event: &HookEvent, metadata: &Metadata) -> String {
    let label = provider_label(&event.provider);
    let short = |id: &str| id.chars().take(8).collect::<String>();
    let (short_id, fallback) = match (&event.agent_id, &event.session_id) {
        (Some(id), _) => (
            format!("agent {}", short(id)),
            format!("{label} agent {}", short(id)),
        ),
        (None, Some(id)) => (short(id), format!("{label} session {}", short(id))),
        (None, None) => return label,
    };
    let project = metadata.cwd.as_deref().and_then(project_name);
    display_name(
        project.as_deref(),
        metadata.title.as_deref(),
        &short_id,
        &fallback,
    )
}

pub(crate) fn status_with(
    event: &HookEvent,
    metadata: &Metadata,
    facts: &dyn SessionFacts,
) -> Option<AgentStatus> {
    let mode = mode_of_event(event, facts)?;
    if is_internal(event, metadata, facts) {
        return None;
    }
    Some(AgentStatus {
        provider: event.provider.clone(),
        agent_id: event.status_key(),
        display_name: name_of_status(event, metadata),
        mode,
        updated_at: event.logged_at,
        event_name: event.event_name.clone(),
        session_id: event.session_id.clone(),
        cwd: metadata.cwd.clone(),
        tool_name: event.tool_name.clone(),
        message: event.message.clone(),
        origin: event.origin.clone(),
        stale: false,
        seq: None,
        session_link: None,
        t3_link: event.t3_link.clone(),
    })
}

pub fn status_of_event(event: &HookEvent, facts: &dyn SessionFacts) -> Option<AgentStatus> {
    status_with(event, &Metadata::of(event, facts), facts)
}
