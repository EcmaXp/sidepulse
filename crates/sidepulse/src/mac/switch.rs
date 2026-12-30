use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::registry;
use crate::awake::{ChangeError, SleepSetting};

const HELPER_RULE: &str = "/etc/sudoers.d/sidepulse-disablesleep";
const CHANGE_LIMIT: Duration = Duration::from_secs(3);
const CHECK_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    AllowSleep,
    DisableSleep,
    SleepDisplay,
}

impl Request {
    pub fn command_line(self) -> &'static [&'static str] {
        match self {
            Self::AllowSleep => &[
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/pmset",
                "-a",
                "disablesleep",
                "0",
            ],
            Self::DisableSleep => &[
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/pmset",
                "-a",
                "disablesleep",
                "1",
            ],
            Self::SleepDisplay => &["/usr/bin/pmset", "displaysleepnow"],
        }
    }
}

pub trait Running: Send {
    fn result(&mut self) -> Option<Result<(), String>>;
}

pub trait PowerPrograms: Send {
    fn start(&mut self, request: Request) -> Result<Box<dyn Running>, String>;
    fn is_helper_installed(&mut self) -> bool;
    fn is_sleep_disabled(&mut self) -> Option<bool>;
    fn elapsed(&mut self) -> Duration;
    fn wait(&mut self, time: Duration);
}

pub struct SleepSwitch {
    programs: Box<dyn PowerPrograms>,
    unfinished: Option<Box<dyn Running>>,
    display_request: Option<Box<dyn Running>>,
}

impl SleepSwitch {
    pub fn new(programs: Box<dyn PowerPrograms>) -> Self {
        Self {
            programs,
            unfinished: None,
            display_request: None,
        }
    }

    pub(super) fn real() -> Self {
        Self::new(Box::new(RealPrograms {
            started: Instant::now(),
        }))
    }

    fn finish(
        &mut self,
        running: &mut dyn Running,
        deadline: Duration,
    ) -> Option<Result<(), String>> {
        loop {
            if let Some(result) = running.result() {
                return Some(result);
            }
            if self.programs.elapsed() >= deadline {
                return None;
            }
            self.programs.wait(CHECK_INTERVAL);
        }
    }

    fn wait_for_value(&mut self, wanted: bool, deadline: Duration) -> Result<(), ChangeError> {
        loop {
            match self.programs.is_sleep_disabled() {
                Some(value) if value != wanted => {}
                Some(_) | None => return Ok(()),
            }
            if self.programs.elapsed() >= deadline {
                return Err(ChangeError::Uncertain(
                    "pmset ended without an effect".into(),
                ));
            }
            self.programs.wait(CHECK_INTERVAL);
        }
    }
}

fn is_running(program: &mut Option<Box<dyn Running>>) -> bool {
    let is_running = program
        .as_mut()
        .is_some_and(|program| program.result().is_none());
    if !is_running {
        *program = None;
    }
    is_running
}

impl SleepSetting for SleepSwitch {
    fn is_helper_installed(&mut self) -> bool {
        self.programs.is_helper_installed()
    }

    fn is_disabled(&mut self) -> Option<bool> {
        self.programs.is_sleep_disabled()
    }

    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), ChangeError> {
        if self.is_change_running() {
            return Err(ChangeError::Uncertain("an earlier pmset still runs".into()));
        }
        let request = if is_disabled {
            Request::DisableSleep
        } else {
            Request::AllowSleep
        };
        let deadline = self.programs.elapsed() + CHANGE_LIMIT;
        let mut running = self.programs.start(request).map_err(ChangeError::Refused)?;
        match self.finish(running.as_mut(), deadline) {
            Some(Ok(())) => self.wait_for_value(is_disabled, deadline),
            Some(Err(error)) => Err(ChangeError::Refused(error)),
            None => {
                self.unfinished = Some(running);
                Err(ChangeError::Uncertain("pmset did not end in time".into()))
            }
        }
    }

    fn is_change_running(&mut self) -> bool {
        is_running(&mut self.unfinished)
    }

    fn sleep_display(&mut self) -> Result<(), String> {
        if is_running(&mut self.display_request) {
            return Err("an earlier request still runs".into());
        }
        let deadline = self.programs.elapsed() + CHANGE_LIMIT;
        let mut running = self.programs.start(Request::SleepDisplay)?;
        self.finish(running.as_mut(), deadline).unwrap_or_else(|| {
            self.display_request = Some(running);
            Err("pmset did not end in time".into())
        })
    }

    fn elapsed(&mut self) -> Duration {
        self.programs.elapsed()
    }

    fn wait(&mut self, time: Duration) {
        self.programs.wait(time);
    }
}

struct RealPrograms {
    started: Instant,
}

struct RealProgram(Child);

impl Running for RealProgram {
    fn result(&mut self) -> Option<Result<(), String>> {
        let status = match self.0.try_wait() {
            Ok(status) => status?,
            Err(error) => return Some(Err(error.to_string())),
        };
        Some(if status.success() {
            Ok(())
        } else {
            Err(format!("pmset ended with {status}"))
        })
    }
}

impl PowerPrograms for RealPrograms {
    #[expect(clippy::disallowed_methods)]
    fn start(&mut self, request: Request) -> Result<Box<dyn Running>, String> {
        let line = request.command_line();
        Command::new(line[0])
            .args(&line[1..])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|child| Box::new(RealProgram(child)) as Box<dyn Running>)
            .map_err(|error| error.to_string())
    }

    fn is_helper_installed(&mut self) -> bool {
        Path::new(HELPER_RULE).exists()
    }

    fn is_sleep_disabled(&mut self) -> Option<bool> {
        registry::flag(c"IOPMrootDomain", "SleepDisabled")
            .ok()
            .map(|value| value.unwrap_or(false))
    }

    fn elapsed(&mut self) -> Duration {
        self.started.elapsed()
    }

    fn wait(&mut self, time: Duration) {
        thread::sleep(time);
    }
}
