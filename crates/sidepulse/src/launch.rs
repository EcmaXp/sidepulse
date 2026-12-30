use std::path::{Path, PathBuf};
use std::time::Duration;

const LABEL: &str = "org.nix-community.home.sidepulse-service";
const NOT_LOADED: i32 = 113;
const IN_PROGRESS: i32 = 36;
const END_LIMIT: Duration = Duration::from_secs(45);
const START_LIMIT: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_millis(250);
const AFTER_END: &str = "The old service was told to end, so this Mac may sleep now. \
    See sidepulse service status, and start it with sidepulse service start.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAgent {
    pub path: PathBuf,
    domain: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRequest {
    Print(LaunchAgent),
    Load(LaunchAgent),
    Unload(LaunchAgent),
}

impl LaunchRequest {
    pub fn arguments(&self) -> Vec<String> {
        let target = |agent: &LaunchAgent| format!("{}/{LABEL}", agent.domain);
        match self {
            Self::Print(agent) => vec!["print".into(), target(agent)],
            Self::Unload(agent) => vec!["bootout".into(), target(agent)],
            Self::Load(agent) => vec![
                "bootstrap".into(),
                agent.domain.clone(),
                agent.path.to_string_lossy().into_owned(),
            ],
        }
    }
}

pub trait LaunchControl {
    fn run(&mut self, request: &LaunchRequest) -> Result<i32, String>;
    fn is_answering(&mut self) -> bool;
    fn is_file(&mut self, path: &Path) -> bool;
    fn is_lid_closed(&mut self) -> Result<Option<bool>, String>;
    fn elapsed(&mut self) -> Duration;
    fn wait(&mut self, time: Duration);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Silent,
    NotRunning,
    AlreadyRunning,
    Started,
    Stopped,
    Restarted,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Silent => "loaded, but it does not answer",
            Self::NotRunning => "not running",
            Self::AlreadyRunning => "already running",
            Self::Started => "started",
            Self::Stopped => "stopped",
            Self::Restarted => "restarted",
        }
    }
}

pub struct ServiceLauncher {
    control: Box<dyn LaunchControl>,
    agent: LaunchAgent,
}

impl ServiceLauncher {
    pub fn find(mut control: Box<dyn LaunchControl>, home: &Path, user: u32) -> Option<Self> {
        let folder = home.join("Library/LaunchAgents");
        let agent = LaunchAgent {
            path: folder.join(format!("{LABEL}.plist")),
            domain: format!("gui/{user}"),
        };
        let is_installed = control.is_file(&agent.path);
        is_installed.then_some(Self { control, agent })
    }

    pub fn agent(&self) -> &LaunchAgent {
        &self.agent
    }

    fn is_loaded(&mut self) -> Result<bool, String> {
        match self
            .control
            .run(&LaunchRequest::Print(self.agent.clone()))?
        {
            0 => Ok(true),
            NOT_LOADED => Ok(false),
            code => Err(format!("launchctl print ended with {code}")),
        }
    }

    fn check_lid(&mut self) -> Result<(), String> {
        match self.control.is_lid_closed() {
            Ok(Some(true)) => Err(
                "The lid is closed, and a service that ends sets disablesleep 0: \
                 this Mac could fall asleep. Open the lid, or add --lid-closed."
                    .into(),
            ),
            Ok(Some(false) | None) => Ok(()),
            Err(error) => Err(format!(
                "Cannot see whether the lid is closed ({error}). Add --lid-closed to go on."
            )),
        }
    }

    fn load(&mut self) -> Result<(), String> {
        let deadline = self.control.elapsed() + START_LIMIT;
        let mut result = Ok(0);
        loop {
            let mut is_loaded = self.is_loaded();
            if is_loaded != Ok(true) {
                result = self.control.run(&LaunchRequest::Load(self.agent.clone()));
                is_loaded = self.is_loaded();
            }
            if is_loaded == Ok(true) && self.control.is_answering() {
                return Ok(());
            }
            if self.control.elapsed() >= deadline {
                return Err(match (is_loaded?, result?) {
                    (true, _) => {
                        "launchd has the service, but it does not answer: see its log.".into()
                    }
                    (false, code) => format!("launchctl bootstrap ended with {code}."),
                });
            }
            self.control.wait(INTERVAL);
        }
    }

    fn unload(&mut self) -> Result<(), String> {
        let deadline = self.control.elapsed() + END_LIMIT;
        let result = self.control.run(&LaunchRequest::Unload(self.agent.clone()));
        loop {
            match (self.is_loaded(), &result) {
                (Ok(false), _) => return Ok(()),
                (Ok(true), Ok(code)) if !matches!(*code, 0 | IN_PROGRESS) => {
                    return Err(format!(
                        "launchctl bootout ended with {code}: the service still runs."
                    ));
                }
                _ => {}
            }
            if self.control.elapsed() >= deadline {
                return Err(format!("The service did not end in time. {AFTER_END}"));
            }
            self.control.wait(INTERVAL);
        }
    }

    pub fn status(&mut self) -> Result<Outcome, String> {
        Ok(if !self.is_loaded()? {
            Outcome::NotRunning
        } else if self.control.is_answering() {
            Outcome::Running
        } else {
            Outcome::Silent
        })
    }

    pub fn start(&mut self) -> Result<Outcome, String> {
        match self.status()? {
            Outcome::NotRunning => self.load().map(|()| Outcome::Started),
            Outcome::Running => Ok(Outcome::AlreadyRunning),
            outcome => Ok(outcome),
        }
    }

    pub fn stop(&mut self, may_be_closed: bool) -> Result<Outcome, String> {
        if !self.is_loaded()? {
            return Ok(Outcome::NotRunning);
        }
        if !may_be_closed {
            self.check_lid()?;
        }
        self.unload()?;
        Ok(Outcome::Stopped)
    }

    pub fn restart(&mut self, may_be_closed: bool) -> Result<Outcome, String> {
        if self.stop(may_be_closed)? == Outcome::NotRunning {
            return self.start();
        }
        self.load()
            .map_err(|error| format!("{error} {AFTER_END}"))?;
        Ok(Outcome::Restarted)
    }
}
