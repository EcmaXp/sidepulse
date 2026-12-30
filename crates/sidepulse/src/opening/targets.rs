use std::fmt::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sidepulse_core::{AgentStatus, is_t3_link, jetbrains_bundle, provider_label};

use crate::menu::{MenuSettings, OpenAction, is_t3_origin, normalized_origin};

const ANTIGRAVITY: &str = "com.google.antigravity";
const LINK_STARTS: [&str; 4] = [
    "codex://threads/",
    "claude://",
    "vscode://anthropic.claude-code/open?",
    "t3code://threads/",
];
const MAX_ID_LENGTH: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Codex,
    Claude,
    Grok,
    Antigravity,
    Junie,
    OpenCode,
}

impl Agent {
    fn of(status: &AgentStatus) -> Option<Self> {
        Some(match status.provider.to_lowercase().as_str() {
            "codex" => Self::Codex,
            "claude" => Self::Claude,
            "grok" => Self::Grok,
            "antigravity" if status.origin.as_deref() == Some("Antigravity CLI") => {
                Self::Antigravity
            }
            "junie" => Self::Junie,
            "opencode" => Self::OpenCode,
            _ => return None,
        })
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Grok => "grok",
            Self::Antigravity => "agy",
            Self::Junie => "junie",
            Self::OpenCode => "opencode",
        }
    }

    pub fn arguments(self, session: &str) -> Vec<String> {
        let session = session.to_owned();
        match self {
            Self::Codex => vec!["resume".into(), session],
            Self::Claude | Self::Grok => vec!["--resume".into(), session],
            Self::Antigravity => vec!["--conversation".into(), session],
            Self::Junie => vec![format!("--session-id={session}"), "--resume".into()],
            Self::OpenCode => vec!["--session".into(), session],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommand {
    pub agent: Agent,
    pub session: String,
    pub folder: PathBuf,
}

impl AgentCommand {
    pub fn is_safe(&self) -> bool {
        let session = &self.session;
        let is_id = (1..=MAX_ID_LENGTH).contains(&session.len())
            && !session.starts_with('-')
            && !session.chars().any(char::is_control);
        let folder = self.folder.as_os_str().as_encoded_bytes();
        is_id && self.folder.is_absolute() && !folder.contains(&0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Link(String),
    App(&'static str),
    Resume(AgentCommand),
}

pub trait Installed {
    fn home(&self) -> PathBuf;
    fn opens_link(&self, link: &str) -> bool;
    fn has_app(&self, bundle: &str) -> bool;
    fn claude_desktop_session(&self, session: &str) -> Option<String>;
}

pub fn is_allowed_link(link: &str) -> bool {
    LINK_STARTS.iter().any(|start| link.starts_with(start))
        && link.bytes().all(|byte| byte.is_ascii_graphic())
}

fn percent_encoded(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn session_of(status: &AgentStatus) -> Option<&str> {
    status.session_id.as_deref().filter(|id| !id.is_empty())
}

pub fn is_junie_in_ide(status: &AgentStatus) -> bool {
    status.provider.eq_ignore_ascii_case("junie")
        && normalized_origin(status.origin.as_deref()).contains("jetbrains")
        && jetbrains_terminal(status).is_none()
}

pub fn jetbrains_terminal(status: &AgentStatus) -> Option<&'static str> {
    jetbrains_bundle(&status.provider, status.origin.as_deref()?)
}

fn t3_link(status: &AgentStatus) -> Option<&str> {
    status.t3_link.as_deref().filter(|link| is_t3_link(link))
}

pub fn origin_of(status: &AgentStatus) -> Option<String> {
    if !is_t3_origin(status.origin.as_deref()) && !crate::menu::is_remote(status) {
        let label = || format!("{} in T3 Code", provider_label(&status.provider));
        return t3_link(status)
            .map(|_| label())
            .or_else(|| status.origin.clone());
    }
    status.origin.clone()
}

fn app_target(status: &AgentStatus, installed: &dyn Installed) -> Option<Target> {
    let session = session_of(status);
    Some(match status.provider.to_lowercase().as_str() {
        "antigravity" if status.origin.as_deref() == Some("Antigravity App") => {
            session.map(|_| Target::App(ANTIGRAVITY))?
        }
        "codex" => Target::Link(format!("codex://threads/{}", percent_encoded(session?))),
        "claude" => {
            let desktop = session.and_then(|id| installed.claude_desktop_session(id));
            Target::Link(desktop.map_or_else(
                || "claude://claude.ai/recents".into(),
                |id| format!("claude://code/continue?session={}", percent_encoded(&id)),
            ))
        }
        _ => return None,
    })
}

fn resume_target(status: &AgentStatus, installed: &dyn Installed) -> Option<Target> {
    let folder = status.cwd.as_ref().filter(|folder| !folder.is_empty());
    let command = AgentCommand {
        agent: Agent::of(status)?,
        session: session_of(status)?.to_owned(),
        folder: folder.map_or_else(|| installed.home(), PathBuf::from),
    };
    command.is_safe().then_some(Target::Resume(command))
}

fn target(status: &AgentStatus, action: OpenAction, installed: &dyn Installed) -> Option<Target> {
    match action {
        OpenAction::T3 => t3_link(status).map(|link| Target::Link(link.to_owned())),
        OpenAction::App => app_target(status, installed),
        OpenAction::VsCode => {
            let id = session_of(status).filter(|_| status.provider.eq_ignore_ascii_case("claude"));
            let link = format!(
                "vscode://anthropic.claude-code/open?session={}",
                percent_encoded(id?)
            );
            installed.opens_link(&link).then_some(Target::Link(link))
        }
        OpenAction::Terminal => resume_target(status, installed),
        OpenAction::JetBrains => jetbrains_terminal(status)
            .filter(|bundle| installed.has_app(bundle))
            .map(Target::App),
    }
}

fn preferred(status: &AgentStatus) -> Vec<OpenAction> {
    use OpenAction::{App, JetBrains, T3, Terminal, VsCode};
    let origin = normalized_origin(status.origin.as_deref());
    let has = |words: &[&str]| words.iter().any(|word| origin.contains(word));
    let is_t3 = status.t3_link.as_ref().is_some_and(|link| !link.is_empty());
    let is_claude = status.provider.eq_ignore_ascii_case("claude");
    let is_junie = status.provider.eq_ignore_ascii_case("junie");
    if is_t3 || is_t3_origin(status.origin.as_deref()) {
        vec![T3, Terminal, App, VsCode]
    } else if jetbrains_terminal(status).is_some() || (is_junie && has(&["jetbrains"])) {
        vec![JetBrains, Terminal, App]
    } else if has(&["vscode", "vs code", "visual studio code"]) {
        vec![VsCode, App, Terminal]
    } else if has(&["cli", "terminal", "command line"]) {
        vec![Terminal, App, VsCode]
    } else if has(&["app", "ui", "transcript"]) {
        vec![App, VsCode, Terminal]
    } else if is_claude && !has(&["cursor", "windsurf"]) {
        vec![VsCode, Terminal, App]
    } else {
        vec![App, Terminal, VsCode]
    }
}

pub fn choose(
    status: &AgentStatus,
    settings: &MenuSettings,
    installed: &dyn Installed,
) -> Option<(OpenAction, Target)> {
    let origin = origin_of(status);
    let requested = settings.open_action(&status.provider, origin.as_deref());
    let mut actions = requested.into_iter().chain(preferred(status));
    actions.find_map(|action| Some((action, target(status, action, installed)?)))
}
