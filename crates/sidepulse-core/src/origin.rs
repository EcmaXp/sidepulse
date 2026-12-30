use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOrigin {
    pub kind: String,
    pub label: String,
    pub source: String,
    pub confidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub comm: String,
    pub command: String,
}

impl AgentOrigin {
    fn surface(provider: &str, surface: &str, source: &str) -> Self {
        let label = match (provider, surface) {
            ("codex", "app") => "Codex UI",
            ("codex", "cli") => "Codex CLI",
            ("codex", "vscode") => "Codex in VS Code",
            ("codex", "cursor") => "Codex in Cursor",
            ("codex", "windsurf") => "Codex in Windsurf",
            ("codex", "transcript") => "Codex Transcript",
            ("claude", "app") => "Claude App",
            ("claude", "cli") => "Claude Code CLI",
            ("claude", "vscode") => "Claude in VS Code",
            ("claude", "cursor") => "Claude in Cursor",
            ("claude", "windsurf") => "Claude in Windsurf",
            ("claude", "transcript") => "Claude Transcript",
            ("grok", "app") => "Grok App",
            ("grok", "cli") => "Grok CLI",
            ("grok", "vscode") => "Grok in VS Code",
            ("grok", "cursor") => "Grok in Cursor",
            ("grok", "windsurf") => "Grok in Windsurf",
            ("grok", "transcript") => "Grok Transcript",
            ("junie", "cli") => "Junie CLI",
            ("junie", "ide") => "Junie in JetBrains IDE",
            ("junie", "transcript") => "Junie Transcript",
            (_, "t3code") => &format!("{} in T3 Code", provider_label(provider)),
            _ => &provider_label(provider),
        };
        Self {
            kind: format!("{provider}_{surface}"),
            label: label.into(),
            source: source.into(),
            confidence: "inferred".into(),
        }
    }

    pub fn fallback(provider: &str) -> Self {
        Self {
            kind: format!("{provider}_unknown"),
            label: provider_label(provider),
            source: "fallback:provider".into(),
            confidence: "unknown".into(),
        }
    }
}

pub fn origin_from_environment(
    provider: &str,
    env: &HashMap<String, String>,
) -> Option<AgentOrigin> {
    if let Some(label) = env
        .get("SIDEPULSE_AGENT_ORIGIN")
        .and_then(|value| clean_label(value))
    {
        let kind = env
            .get("SIDEPULSE_AGENT_ORIGIN_KIND")
            .and_then(|value| clean_label(value))
            .unwrap_or_else(|| normalize_kind(&label));
        return Some(AgentOrigin {
            kind,
            label,
            source: "env:SIDEPULSE_AGENT_ORIGIN".into(),
            confidence: "explicit".into(),
        });
    }
    let bundle = env
        .get("__CFBundleIdentifier")
        .map(|bundle| bundle.trim().to_lowercase())
        .unwrap_or_default();
    if env
        .get("T3CODE_THREAD_ID")
        .is_some_and(|id| clean_label(id).is_some())
    {
        return Some(AgentOrigin::surface(
            provider,
            "t3code",
            "env:T3CODE_THREAD_ID",
        ));
    }
    if bundle == "com.t3tools.t3code" {
        return Some(AgentOrigin::surface(
            provider,
            "t3code",
            "env:__CFBundleIdentifier",
        ));
    }
    let term = env.get("TERM_PROGRAM").map_or("", |value| value.trim());
    if term.eq_ignore_ascii_case("vscode") || env.keys().any(|key| key.starts_with("VSCODE_")) {
        return Some(AgentOrigin::surface(provider, "vscode", "env:VSCODE"));
    }
    let is_jetbrains_terminal = env
        .get("TERMINAL_EMULATOR")
        .is_some_and(|name| name.eq_ignore_ascii_case("jetbrains-jediterm"));
    if !bundle.is_empty() {
        let surface = match provider {
            "codex"
                if ["openai", "chatgpt", "codex"]
                    .iter()
                    .any(|part| bundle.contains(part)) =>
            {
                Some("app")
            }
            "claude" if bundle.contains("anthropic") => Some("app"),
            "grok" if bundle.contains("grok") => Some("app"),
            "junie" if bundle.contains("jetbrains") && !is_jetbrains_terminal => Some("ide"),
            _ => None,
        };
        if let Some(surface) = surface {
            return Some(AgentOrigin::surface(
                provider,
                surface,
                "env:__CFBundleIdentifier",
            ));
        }
    }
    let source = if bundle.starts_with("com.jetbrains.") || bundle == "com.google.android.studio" {
        "env:__CFBundleIdentifier"
    } else if is_jetbrains_terminal {
        "env:TERMINAL_EMULATOR"
    } else {
        return None;
    };
    let place = jetbrains_ide(&bundle).unwrap_or("JetBrains terminal");
    Some(AgentOrigin {
        kind: format!("{provider}_cli"),
        label: jetbrains_terminal_label(provider, place),
        source: source.into(),
        confidence: "inferred".into(),
    })
}

const JETBRAINS_IDES: [(&str, &str); 12] = [
    ("com.jetbrains.intellij", "IntelliJ IDEA"),
    ("com.jetbrains.pycharm", "PyCharm"),
    ("com.jetbrains.webstorm", "WebStorm"),
    ("com.jetbrains.goland", "GoLand"),
    ("com.jetbrains.phpstorm", "PhpStorm"),
    ("com.jetbrains.rider", "Rider"),
    ("com.jetbrains.clion", "CLion"),
    ("com.jetbrains.rubymine", "RubyMine"),
    ("com.jetbrains.datagrip", "DataGrip"),
    ("com.google.android.studio", "Android Studio"),
    ("com.jetbrains.intellij.ce", "IntelliJ IDEA Community"),
    ("com.jetbrains.pycharm.ce", "PyCharm Community"),
];

fn jetbrains_ide(bundle: &str) -> Option<&'static str> {
    let ide = JETBRAINS_IDES.iter().find(|(known, _)| *known == bundle);
    ide.map(|(_, name)| *name)
}

fn jetbrains_terminal_label(provider: &str, place: &str) -> String {
    format!("{} CLI in {place}", provider_label(provider))
}

pub fn jetbrains_bundle(provider: &str, origin: &str) -> Option<&'static str> {
    let is_origin = |name: &str| jetbrains_terminal_label(provider, name) == origin;
    let ide = JETBRAINS_IDES.iter().find(|(_, name)| is_origin(name));
    ide.map(|(bundle, _)| *bundle)
}

pub fn detect_origin(
    provider: &str,
    env: &HashMap<String, String>,
    ancestry: impl FnOnce() -> Vec<ProcessInfo>,
) -> AgentOrigin {
    origin_from_environment(provider, env)
        .or_else(|| origin_from_processes(provider, &ancestry()))
        .or_else(|| origin_from_terminal_environment(provider, env))
        .or_else(|| {
            let is_cli = env
                .get("CLAUDE_CODE_ENTRYPOINT")
                .is_some_and(|name| name == "cli");
            (provider == "claude" && is_cli)
                .then(|| AgentOrigin::surface(provider, "cli", "env:CLAUDE_CODE_ENTRYPOINT"))
        })
        .unwrap_or_else(|| AgentOrigin::fallback(provider))
}

pub fn origin_from_terminal_environment(
    provider: &str,
    env: &HashMap<String, String>,
) -> Option<AgentOrigin> {
    env.get("TERM_PROGRAM")
        .filter(|term| !term.trim().is_empty() && !term.trim().eq_ignore_ascii_case("vscode"))
        .map(|_| AgentOrigin::surface(provider, "cli", "env:TERM_PROGRAM"))
}

const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "python", "python3", "env"];

fn process_basename(info: &ProcessInfo) -> String {
    let command = shlex::split(&info.command).and_then(|words| words.into_iter().next());
    std::iter::once(info.comm.as_str())
        .chain(command.as_deref())
        .filter_map(|path| path.trim_end_matches('/').rsplit('/').next())
        .map(|name| name.trim().to_lowercase())
        .find(|name| !name.is_empty() && !SHELLS.contains(&name.as_str()))
        .unwrap_or_default()
}

pub fn is_junie_process(info: &ProcessInfo) -> bool {
    let command = info.command.to_lowercase();
    process_basename(info) == "junie"
        || [
            "/junie.app/",
            "junie-release-",
            "matterhorn.ej.app.cli.standalone",
        ]
        .iter()
        .any(|marker| command.contains(marker))
}

pub fn origin_from_processes(provider: &str, processes: &[ProcessInfo]) -> Option<AgentOrigin> {
    let haystack = processes
        .iter()
        .map(|info| format!("{}\n{}", info.comm, info.command))
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    for (tokens, surface, source) in [
        (
            &["visual studio code.app", "code helper", "vscode"][..],
            "vscode",
            "process:Visual Studio Code",
        ),
        (
            &["cursor.app", "cursor helper"][..],
            "cursor",
            "process:Cursor",
        ),
        (
            &["windsurf.app", "windsurf helper"][..],
            "windsurf",
            "process:Windsurf",
        ),
    ] {
        if tokens.iter().any(|token| haystack.contains(token)) {
            return Some(AgentOrigin::surface(provider, surface, source));
        }
    }
    let app = match provider {
        "codex" if haystack.contains("codex.app") || haystack.contains("chatgpt.app") => {
            Some("process:Codex.app")
        }
        "claude" if haystack.contains("claude.app") => Some("process:Claude.app"),
        "grok" if haystack.contains("grok.app") => Some("process:Grok.app"),
        "junie"
            if [
                "intellij idea.app",
                "pycharm.app",
                "webstorm.app",
                "goland.app",
                "phpstorm.app",
                "rubymine.app",
                "rustrover.app",
                "rider.app",
                "clion.app",
            ]
            .iter()
            .any(|token| haystack.contains(token)) =>
        {
            return Some(AgentOrigin::surface(
                provider,
                "ide",
                "process:JetBrains IDE",
            ));
        }
        _ => None,
    };
    if let Some(source) = app {
        return Some(AgentOrigin::surface(provider, "app", source));
    }
    for info in processes {
        let basename = process_basename(info);
        let is_cli = match provider {
            "codex" => basename.as_str() == "codex",
            "claude" => ["claude", "claude-code"].contains(&basename.as_str()),
            "grok" => basename.as_str() == "grok",
            "junie" => basename.as_str() == "junie",
            _ => false,
        };
        if is_cli {
            return Some(AgentOrigin::surface(
                provider,
                "cli",
                &format!("process:{provider}"),
            ));
        }
    }
    None
}

pub fn origin_label_from_payload(provider: &str, raw: &Value) -> Option<String> {
    for key in [
        "agent_origin",
        "agentOrigin",
        "agent_origin_label",
        "origin_label",
    ] {
        if let Some(label) = raw.get(key).and_then(Value::as_str).and_then(clean_label) {
            return Some(label);
        }
    }
    let structured = raw
        .get("sidepulse_origin")
        .or_else(|| raw.get("sidepulseOrigin"));
    if let Some(value) = structured {
        if let Some(label) = value.as_str().and_then(clean_label) {
            return Some(label);
        }
        for key in ["label", "name", "origin"] {
            if let Some(label) = value.get(key).and_then(Value::as_str).and_then(clean_label) {
                return Some(label);
            }
        }
    }
    match raw.get("source").and_then(Value::as_str) {
        Some("codex-transcripts") | Some("claude-transcripts") => {
            Some(AgentOrigin::surface(provider, "transcript", "source:transcript").label)
        }
        _ => None,
    }
}

fn clean_label(value: &str) -> Option<String> {
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

fn normalize_kind(value: &str) -> String {
    let kind = value
        .to_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    if kind.is_empty() {
        "custom".into()
    } else {
        kind
    }
}

pub fn provider_label(provider: &str) -> String {
    if provider == "opencode" {
        return provider.to_owned();
    }
    let mut letters = provider.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    first.unwrap_or_default() + letters.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn environment_precedence_and_structured_origin_match_legacy_rules() {
        let env = HashMap::from([
            ("SIDEPULSE_AGENT_ORIGIN".into(), "  My  Editor ".into()),
            ("TERM_PROGRAM".into(), "vscode".into()),
        ]);
        let origin = origin_from_environment("codex", &env).unwrap();
        assert_eq!(origin.label, "My Editor");
        assert_eq!(origin.kind, "my_editor");
        assert_eq!(origin.confidence, "explicit");

        let env = HashMap::from([("VSCODE_GIT_IPC_HANDLE".into(), "x".into())]);
        assert_eq!(
            origin_from_environment("claude", &env).unwrap().label,
            "Claude in VS Code"
        );
        assert_eq!(
            origin_label_from_payload("codex", &json!({"sidepulse_origin":{"label":"Codex UI"}})),
            Some("Codex UI".into())
        );
        assert_eq!(
            origin_label_from_payload("codex", &json!({"source":"codex-transcripts"})),
            Some("Codex Transcript".into())
        );
    }

    #[test]
    fn process_origin_prefers_editor_before_cli() {
        let processes = vec![
            ProcessInfo {
                pid: 10,
                ppid: Some(20),
                comm: "/usr/bin/codex".into(),
                command: "codex exec".into(),
            },
            ProcessInfo {
                pid: 20,
                ppid: None,
                comm: "Code Helper".into(),
                command: "/Applications/Visual Studio Code.app/Contents/MacOS/Code Helper".into(),
            },
        ];
        let origin = origin_from_processes("codex", &processes).unwrap();
        assert_eq!(origin.label, "Codex in VS Code");
        assert_eq!(origin.source, "process:Visual Studio Code");
        let origin = origin_from_processes(
            "claude",
            &[ProcessInfo {
                pid: 1,
                ppid: None,
                comm: "/usr/bin/claude".into(),
                command: "claude".into(),
            }],
        )
        .unwrap();
        assert_eq!(origin.label, "Claude Code CLI");
    }
}

#[cfg(test)]
mod captured_parity {
    use super::*;
    #[test]
    fn captured_python_process_and_environment_cases_match() {
        let cases: Value =
            serde_json::from_str(include_str!("../resources/parity/python-origins.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let provider = case["provider"].as_str().unwrap();
            let actual = if let Some(env) = case.get("env") {
                origin_from_environment(provider, &serde_json::from_value(env.clone()).unwrap())
            } else {
                origin_from_processes(
                    provider,
                    &serde_json::from_value::<Vec<ProcessInfo>>(case["processes"].clone()).unwrap(),
                )
            };
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                case["expected"],
                "{case}"
            );
        }
    }
}
