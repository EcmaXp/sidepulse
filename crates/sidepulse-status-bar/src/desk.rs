use std::env;
use std::path::PathBuf;
use std::time::SystemTime;

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSString, NSURL};
use sidepulse::mac::{self, RunningProcesses};
use sidepulse::menu::TerminalApp;
use sidepulse::opening::{
    AgentCommand, Desk, Installed, Launch, LiveTerminal, ResumeRequest, Resumption,
    claude_desktop_session, installed_terminal, is_allowed_link, live_terminal,
};
use sidepulse::user_files::{UserFiles, expanded};
use sidepulse_core::AgentStatus;

pub struct MacDesk {
    files: UserFiles,
}

impl MacDesk {
    pub fn new(files: UserFiles) -> Self {
        Self { files }
    }
}

impl Installed for MacDesk {
    fn home(&self) -> PathBuf {
        self.files.home().to_path_buf()
    }

    fn opens_link(&self, link: &str) -> bool {
        let link = NSURL::URLWithString(&NSString::from_str(link));
        link.is_some_and(|link| {
            let workspace = NSWorkspace::sharedWorkspace();
            workspace.URLForApplicationToOpenURL(&link).is_some()
        })
    }

    fn has_app(&self, bundle: &str) -> bool {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
            .is_some()
    }

    fn claude_desktop_session(&self, session: &str) -> Option<String> {
        claude_desktop_session(self.files.home(), session)
    }
}

impl Desk for MacDesk {
    fn live_terminal(&self, status: &AgentStatus) -> Option<LiveTerminal> {
        let home = self.files.home();
        let config = env::var_os("CLAUDE_CONFIG_DIR").filter(|folder| !folder.is_empty());
        let config = config.map_or_else(
            || home.join(".claude"),
            |folder| expanded(folder.as_ref(), home),
        );
        live_terminal(
            status,
            &config,
            &self.files.hook_log("junie"),
            &RunningProcesses,
        )
    }

    fn terminal_app(&self, terminal: TerminalApp) -> Option<String> {
        installed_terminal(terminal, self.files.home())
    }

    fn launch(&self, launch: &Launch) -> Result<bool, String> {
        mac::launch(launch)
    }

    fn open_link(&self, link: &str) -> Result<(), String> {
        let link = Some(link).filter(|link| is_allowed_link(link));
        let link = link.and_then(|link| NSURL::URLWithString(&NSString::from_str(link)));
        let is_open = link.is_some_and(|link| NSWorkspace::sharedWorkspace().openURL(&link));
        is_open
            .then_some(())
            .ok_or_else(|| "no app opens this session".into())
    }

    fn save_request(&self, command: &AgentCommand, title: &str) -> Result<Resumption, String> {
        let program = env::current_exe().map_err(|error| error.to_string())?;
        ResumeRequest::new(command.clone(), title, SystemTime::now())
            .save(&self.files.resume_requests(), &program)
            .map_err(|error| error.to_string())
    }
}
