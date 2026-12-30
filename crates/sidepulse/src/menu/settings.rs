use std::collections::BTreeMap;

use serde_json::Value;

use super::sessions::is_t3_origin;
use crate::settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    T3,
    App,
    Terminal,
    VsCode,
    JetBrains,
}

impl OpenAction {
    fn from_key(key: &str) -> Option<Self> {
        Some(match key {
            "t3code" => Self::T3,
            "app" => Self::App,
            "terminal" => Self::Terminal,
            "vscode" => Self::VsCode,
            "jetbrains" => Self::JetBrains,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TerminalApp {
    #[default]
    Terminal,
    ITerm,
    Ghostty,
    Warp,
    Kitty,
    WezTerm,
    Alacritty,
    Custom,
}

impl TerminalApp {
    fn from_key(value: &Value) -> Self {
        match value.as_str().unwrap_or_default() {
            "iterm" => Self::ITerm,
            "ghostty" => Self::Ghostty,
            "warp" => Self::Warp,
            "kitty" => Self::Kitty,
            "wezterm" => Self::WezTerm,
            "alacritty" => Self::Alacritty,
            "custom" => Self::Custom,
            _ => Self::Terminal,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuSettings {
    pub shows_icon: bool,
    pub hides_ended_sessions: bool,
    pub session_timeout_seconds: f64,
    pub terminal: TerminalApp,
    pub custom_terminal: String,
    open_actions: BTreeMap<String, OpenAction>,
    grok_action: OpenAction,
}

fn origin_key(origin: &str) -> String {
    let mut key = String::new();
    for letter in origin.trim().to_lowercase().chars() {
        if letter.is_ascii_alphanumeric() {
            key.push(letter);
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    let key = key.trim_matches('_');
    if key.is_empty() { "unknown" } else { key }.to_owned()
}

fn is_on(value: &Value, default: bool) -> bool {
    value.as_bool().unwrap_or(default)
}

impl MenuSettings {
    pub fn parse(document: &Value, settings: &Settings) -> Self {
        let action = |value: &Value| value.as_str().and_then(OpenAction::from_key);
        let preferences = document["session_open_preferences"].as_object();
        let mut open_actions: BTreeMap<String, OpenAction> = preferences
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.to_lowercase(), action(value)?)))
            .collect();
        let grok = open_actions.remove("grok");
        let terminal = &document["session_terminal"];
        let list = &document["agent_list"];
        Self {
            shows_icon: is_on(&document["show_menu_bar_icon"], true),
            hides_ended_sessions: is_on(&list["hide_sessions_on_exit"], false),
            session_timeout_seconds: settings.session_timeout_seconds,
            terminal: TerminalApp::from_key(&terminal["app"]),
            custom_terminal: terminal["custom_path"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            open_actions,
            grok_action: action(&document["grok_session_open_action"])
                .or(grok)
                .unwrap_or(OpenAction::Terminal),
        }
    }

    pub fn open_action(&self, provider: &str, origin: Option<&str>) -> Option<OpenAction> {
        let provider = provider.to_lowercase();
        let named = |key: &str| self.open_actions.get(key).copied();
        if let Some(origin) = origin.filter(|origin| !origin.is_empty()) {
            let key = origin_key(origin);
            let chosen = named(&format!("origin:{provider}:{key}"))
                .or_else(|| named(&format!("origin:{key}")));
            if chosen.is_some() {
                return chosen;
            }
            if is_t3_origin(Some(origin)) {
                return named("t3code");
            }
        }
        if provider == "grok" {
            return Some(self.grok_action);
        }
        named(&provider)
    }
}
