use std::path::{Path, PathBuf};

use sidepulse_core::{AgentStatus, casefolded, provider_label};

use super::request::{Resumption, shell_line};
use crate::menu::{TerminalApp, title_and_project};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    TerminalTty,
    TerminalText,
    ITermTty,
    ITermText,
    ITermStart,
    GhosttyTty,
    GhosttyText,
    GhosttyTitle,
    GhosttyStart,
}

impl Script {
    pub fn source(self) -> &'static str {
        match self {
            Self::TerminalTty => include_str!("scripts/terminal-tty.applescript"),
            Self::TerminalText => include_str!("scripts/terminal-text.applescript"),
            Self::ITermTty => include_str!("scripts/iterm-tty.applescript"),
            Self::ITermText => include_str!("scripts/iterm-text.applescript"),
            Self::ITermStart => include_str!("scripts/iterm-start.applescript"),
            Self::GhosttyTty => include_str!("scripts/ghostty-tty.applescript"),
            Self::GhosttyText => include_str!("scripts/ghostty-text.applescript"),
            Self::GhosttyTitle => include_str!("scripts/ghostty-title.applescript"),
            Self::GhosttyStart => include_str!("scripts/ghostty-start.applescript"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    Bundle(&'static str),
    FileIn { app: String, file: PathBuf },
    CommandIn { app: String, words: Vec<String> },
    TextFile(PathBuf),
    Script(Script, Vec<String>),
}

impl Launch {
    pub fn command_line(&self) -> Vec<String> {
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let open = |words: &[&str]| -> Vec<String> {
            let words = words.iter().map(|word| (*word).to_owned());
            std::iter::once("/usr/bin/open".to_owned())
                .chain(words)
                .collect()
        };
        match self {
            Self::Bundle(bundle) => open(&["-b", bundle]),
            Self::FileIn { app, file } => open(&["-a", app, &path(file)]),
            Self::CommandIn { app, words } => {
                let mut line = open(&["-n", "-a", app, "--args"]);
                line.extend(words.iter().cloned());
                line
            }
            Self::TextFile(file) => open(&["-t", &path(file)]),
            Self::Script(script, arguments) => {
                let start = ["/usr/bin/osascript", "-e", script.source(), "sidepulse"];
                let start = start.map(str::to_owned).into_iter();
                start.chain(arguments.iter().cloned()).collect()
            }
        }
    }
}

pub fn title_of(status: &AgentStatus) -> String {
    let (title, project) = title_and_project(status);
    let label = provider_label(&status.provider);
    let parts = [Some(label), Some(title), project];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(" ").trim().to_owned()
}

fn short_id(status: &AgentStatus) -> String {
    let id = status.session_id.as_deref().unwrap_or_default();
    id.chars().take(8).collect()
}

pub fn window_title(title: &str, short_id: &str) -> String {
    let mut parts = vec!["SidePulse".to_owned()];
    if !title.is_empty() {
        parts.push(title.to_owned());
    }
    if !short_id.is_empty() {
        parts.push(format!("({short_id})"));
    }
    parts.join(" ")
}

fn distinct(terms: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut distinct = Vec::new();
    for term in terms {
        let term = term.trim().to_owned();
        if !term.is_empty() && !distinct.contains(&term) {
            distinct.push(term);
        }
    }
    distinct
}

fn terminal_of_path(path: &str) -> TerminalApp {
    let name = Path::new(path).file_name().unwrap_or_default();
    let name = casefolded(&name.to_string_lossy());
    let named = [
        ("iterm", TerminalApp::ITerm),
        ("ghost", TerminalApp::Ghostty),
        ("warp", TerminalApp::Warp),
        ("kitty", TerminalApp::Kitty),
        ("wezterm", TerminalApp::WezTerm),
        ("alacritty", TerminalApp::Alacritty),
    ];
    if name == "terminal.app" {
        return TerminalApp::Terminal;
    }
    let found = named.iter().find(|(part, _)| name.contains(part));
    found.map_or(TerminalApp::Custom, |(_, terminal)| *terminal)
}

pub fn installed_terminal(terminal: TerminalApp, home: &Path) -> Option<String> {
    let (paths, names): (&[&str], &[&str]) = match terminal {
        TerminalApp::Terminal => (
            &[
                "/System/Applications/Utilities/Terminal.app",
                "/Applications/Utilities/Terminal.app",
            ],
            &["Terminal.app"],
        ),
        TerminalApp::ITerm => (&[], &["iTerm.app", "iTerm2.app"]),
        TerminalApp::Ghostty => (&[], &["Ghostty.app", "Ghostly.app"]),
        TerminalApp::Warp => (&[], &["Warp.app"]),
        TerminalApp::Kitty => (&[], &["kitty.app", "Kitty.app"]),
        TerminalApp::WezTerm => (&[], &["WezTerm.app"]),
        TerminalApp::Alacritty => (&[], &["Alacritty.app"]),
        TerminalApp::Custom => (&[], &[]),
    };
    let folders = [PathBuf::from("/Applications"), home.join("Applications")];
    let in_folders = folders
        .iter()
        .flat_map(|folder| names.iter().map(|name| folder.join(name)));
    paths
        .iter()
        .map(PathBuf::from)
        .chain(in_folders)
        .find(|path| path.exists())
        .map(|path| path.to_string_lossy().into_owned())
}

pub fn focus_agent(app: TerminalApp, tty: &str) -> Option<Launch> {
    let script = match app {
        TerminalApp::Terminal => Script::TerminalTty,
        TerminalApp::ITerm => Script::ITermTty,
        TerminalApp::Ghostty => Script::GhosttyTty,
        _ => return None,
    };
    let name = tty.strip_prefix("/dev/").unwrap_or(tty);
    Some(Launch::Script(
        script,
        vec![tty.to_owned(), name.to_owned()],
    ))
}

pub fn focus_title(
    terminal: TerminalApp,
    custom: &str,
    status: &AgentStatus,
    title: &str,
) -> Option<Vec<Launch>> {
    let terminal = if terminal == TerminalApp::Custom {
        terminal_of_path(custom)
    } else {
        terminal
    };
    let id = status.session_id.clone().unwrap_or_default();
    let window = window_title(title, &short_id(status));
    let folder = status.cwd.clone().unwrap_or_default();
    let all = || distinct([id.clone(), folder, title.to_owned(), window.clone()]);
    Some(match terminal {
        TerminalApp::Terminal => vec![Launch::Script(Script::TerminalText, all())],
        TerminalApp::ITerm => vec![Launch::Script(Script::ITermText, all())],
        TerminalApp::Ghostty => {
            let markers = [
                id.clone(),
                short_id(status),
                window.clone(),
                title.to_owned(),
            ];
            let own_title = distinct([title_and_project(status).0]);
            let mut launches = vec![Launch::Script(Script::GhosttyText, distinct(markers))];
            if !own_title.is_empty() {
                launches.push(Launch::Script(Script::GhosttyTitle, own_title));
            }
            launches
        }
        _ => return None,
    })
}

pub fn start_in_terminal(
    terminal: TerminalApp,
    custom: &str,
    resumption: &Resumption,
    installed: &dyn Fn(TerminalApp) -> Option<String>,
) -> Vec<Launch> {
    let line = &resumption.line;
    let in_file = |app: String| Launch::FileIn {
        app,
        file: resumption.script.clone(),
    };
    let with_words = |app: String, start: &[&str]| Launch::CommandIn {
        app,
        words: start
            .iter()
            .map(|word| (*word).to_owned())
            .chain(line.iter().cloned())
            .collect(),
    };
    let system = || {
        let app = installed(TerminalApp::Terminal);
        in_file(app.unwrap_or_else(|| "Terminal".into()))
    };
    let (terminal, app) = if terminal == TerminalApp::Custom {
        let exists = custom.starts_with('/') && Path::new(custom).exists();
        (terminal_of_path(custom), exists.then(|| custom.to_owned()))
    } else {
        (terminal, installed(terminal))
    };
    let Some(app) = app else {
        return vec![system()];
    };
    let text = shell_line(line).unwrap_or_default();
    match terminal {
        TerminalApp::Terminal | TerminalApp::Warp => vec![in_file(app)],
        TerminalApp::ITerm => vec![Launch::Script(Script::ITermStart, vec![text])],
        TerminalApp::Ghostty => vec![
            Launch::Script(Script::GhosttyStart, vec![text]),
            with_words(app, &["-e"]),
        ],
        TerminalApp::WezTerm => vec![with_words(app, &["start", "--new-tab", "--"])],
        TerminalApp::Kitty | TerminalApp::Alacritty | TerminalApp::Custom => {
            vec![with_words(app, &["-e"])]
        }
    }
}
