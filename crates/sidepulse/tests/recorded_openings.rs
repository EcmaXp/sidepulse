use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sidepulse::menu::{MenuSettings, TerminalApp};
use sidepulse::opening::{
    AgentCommand, Desk, Installed, Launch, LiveTerminal, Resumption, Script,
    claude_desktop_session, is_allowed_link, open_session,
};
use sidepulse::settings::Settings;
use sidepulse_core::{AgentStatus, provider_label};

const HOME: &str = "{home}";

struct RecordedDesk<'a> {
    facts: &'a Value,
    home: PathBuf,
    calls: RefCell<Vec<Value>>,
}

impl Installed for RecordedDesk<'_> {
    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    fn opens_link(&self, _link: &str) -> bool {
        self.facts["has_vscode"] == true
    }

    fn has_app(&self, _bundle: &str) -> bool {
        self.facts["has_ide"] == true
    }

    fn claude_desktop_session(&self, session: &str) -> Option<String> {
        claude_desktop_session(&self.home, session)
    }
}

impl Desk for RecordedDesk<'_> {
    fn live_terminal(&self, status: &AgentStatus) -> Option<LiveTerminal> {
        let has_lookup = ["claude", "junie"].contains(&status.provider.to_lowercase().as_str());
        let has_session = status.session_id.as_ref().is_some_and(|id| !id.is_empty());
        let terminal = &self.facts["terminal"];
        let tty = terminal["tty"].as_str()?.to_owned();
        let app = match terminal["app"].as_str() {
            Some("ghostty") => Some(TerminalApp::Ghostty),
            Some("terminal") => Some(TerminalApp::Terminal),
            _ => None,
        };
        (has_lookup && has_session).then_some(LiveTerminal { app, tty })
    }

    fn terminal_app(&self, _terminal: TerminalApp) -> Option<String> {
        Some("/Applications/Terminal.app".into())
    }

    fn launch(&self, launch: &Launch) -> Result<bool, String> {
        match launch {
            Launch::Bundle(bundle) => self.calls.borrow_mut().push(json!({"app": bundle})),
            Launch::Script(Script::TerminalTty | Script::GhosttyTty, _) => {
                return Ok(self.facts["can_focus"] == true);
            }
            Launch::Script(..) => return Ok(false),
            _ => {}
        }
        Ok(true)
    }

    fn open_link(&self, link: &str) -> Result<(), String> {
        assert!(is_allowed_link(link), "{link}");
        self.calls.borrow_mut().push(json!({"link": link}));
        Ok(())
    }

    fn save_request(&self, command: &AgentCommand, _title: &str) -> Result<Resumption, String> {
        let mut line = vec![command.agent.program().to_owned()];
        line.extend(command.agent.arguments(&command.session));
        let folder = command.folder.to_str().unwrap();
        let folder = folder.replace(self.home.to_str().unwrap(), HOME);
        let call = json!({"folder": folder, "line": line});
        self.calls.borrow_mut().push(call);
        Ok(Resumption {
            line: vec!["x".into()],
            script: "/x".into(),
        })
    }
}

#[test]
fn a_click_opens_what_it_opens_in_python() {
    let committed = include_str!("../resources/parity/python-openings.json");
    let recorded = std::env::var("SIDEPULSE_RECORDED_CASES")
        .map(|folder| fs::read_to_string(format!("{folder}/python-openings.json")).unwrap());
    let cases: Vec<Value> = serde_json::from_str(recorded.as_deref().unwrap_or(committed)).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let folder = tempfile::tempdir().unwrap();
        for (name, row) in case["desktop"].as_object().unwrap() {
            let path = folder
                .path()
                .join("Library/Application Support/Claude/claude-code-sessions")
                .join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, row.to_string()).unwrap();
        }
        let status: AgentStatus = serde_json::from_value(case["status"].clone()).unwrap();
        let settings = Settings::parse(&case["settings"], Path::new("/nonexistent"));
        let settings = MenuSettings::parse(&case["settings"], &settings);
        let desk = RecordedDesk {
            facts: &case["facts"],
            home: folder.path().to_path_buf(),
            calls: RefCell::default(),
        };
        let result = open_session(&status, &settings, &desk);
        let mut calls = desk.calls.into_inner();
        if matches!(&result, Err(error) if error.contains("JetBrains")) {
            assert!(calls.is_empty());
            assert_eq!(status.provider.to_lowercase(), "junie");
            assert!(status.origin.unwrap().to_lowercase().contains("jetbrains"));
            continue;
        }
        calls.extend(result.err().map(|message| json!({"message": message})));
        let name = provider_label(&status.provider);
        let expected = case["calls"].to_string();
        let expected = expected.replace(
            &json!(format!("for {}.", status.display_name)).to_string()[1..],
            &json!(format!("for {name}.")).to_string()[1..],
        );
        assert_eq!(json!(calls).to_string(), expected, "{case}");
    }
}
