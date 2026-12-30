use std::fmt;
use std::time::Duration;

use sidepulse_core::AwakePolicy;

const NOTE_INTERVAL: Duration = Duration::from_secs(60);
const RETRY_PAUSE: Duration = Duration::from_secs(30);
const ALLOW_PAUSE: Duration = Duration::from_secs(5);
const CLOSE_LIMIT: Duration = Duration::from_secs(6);
const CLOSE_INTERVAL: Duration = Duration::from_millis(250);

pub trait AwakeAssertion: Send {
    fn hold(&mut self) -> Result<(), String>;
    fn release(&mut self);
    fn is_held(&mut self) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeError {
    Refused(String),
    Uncertain(String),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) | Self::Uncertain(reason) => formatter.write_str(reason),
        }
    }
}

pub trait SleepSetting: Send {
    fn is_helper_installed(&mut self) -> bool;
    fn is_disabled(&mut self) -> Option<bool>;
    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), ChangeError>;
    fn is_change_running(&mut self) -> bool;
    fn sleep_display(&mut self) -> Result<(), String>;
    fn elapsed(&mut self) -> Duration;
    fn wait(&mut self, time: Duration);

    fn retry_pause(&self) -> Duration {
        RETRY_PAUSE
    }
}

pub trait Marker: Send {
    fn is_set(&mut self) -> bool;
    fn set(&mut self) -> Result<(), String>;
    fn clear(&mut self) -> Result<(), String>;
}

pub struct KeepAwake {
    assertion: Box<dyn AwakeAssertion>,
    is_enabled: bool,
    pub is_requested: bool,
    pub last_error: Option<String>,
}

impl KeepAwake {
    pub fn new(assertion: Box<dyn AwakeAssertion>) -> Self {
        Self {
            assertion,
            is_enabled: true,
            is_requested: false,
            last_error: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    pub fn is_held(&mut self) -> bool {
        self.assertion.is_held()
    }

    pub fn set_enabled(&mut self, is_enabled: bool) {
        if self.is_enabled != is_enabled {
            self.is_enabled = is_enabled;
            if !is_enabled {
                self.release();
                self.is_requested = false;
            }
        }
    }

    pub fn request(&mut self, is_requested: bool) {
        self.is_requested = is_requested;
        if !self.is_enabled || !is_requested {
            self.release();
        } else if !self.is_held() {
            self.last_error = self.assertion.hold().err();
        }
    }

    pub fn release(&mut self) {
        if self.is_held() {
            self.assertion.release();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Nobody,
    Us,
    Other,
    Unsettled,
}

pub struct ClosedLidAwake {
    setting: Box<dyn SleepSetting>,
    marker: Box<dyn Marker>,
    owner: Owner,
    is_allowed: bool,
    last_policy: AwakePolicy,
    next_disable: Duration,
    next_allow: Duration,
    next_reset_note: Duration,
    notes: Vec<String>,
    pub is_requested: bool,
    pub last_error: Option<String>,
}

impl ClosedLidAwake {
    pub fn new(mut setting: Box<dyn SleepSetting>, marker: Box<dyn Marker>) -> Self {
        let is_allowed = setting.is_helper_installed();
        let mut controller = Self {
            setting,
            marker,
            owner: Owner::Nobody,
            is_allowed,
            last_policy: AwakePolicy::Never,
            next_disable: Duration::ZERO,
            next_allow: Duration::ZERO,
            next_reset_note: Duration::ZERO,
            notes: Vec::new(),
            is_requested: false,
            last_error: None,
        };
        if controller.marker.is_set() {
            controller.keep_unless_off();
            if controller.owner == Owner::Us {
                controller.note("disablesleep was left on by an earlier run and is taken over");
            }
        }
        controller
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }

    pub fn is_sleep_disabled(&self) -> bool {
        matches!(self.owner, Owner::Us | Owner::Other)
    }

    pub fn is_value_on(&mut self) -> bool {
        self.setting.is_disabled() == Some(true)
    }

    pub fn is_helper_installed(&mut self) -> bool {
        self.setting.is_helper_installed()
    }

    pub fn sleep_display(&mut self) -> Result<(), String> {
        self.setting.sleep_display()
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn note(&mut self, text: &str) {
        self.notes.push(text.to_owned());
    }

    pub fn set_allowed(&mut self, is_allowed: bool, now: Duration) {
        if self.is_allowed != is_allowed {
            if !is_allowed {
                self.release(now);
            }
            self.is_allowed = is_allowed;
            self.next_disable = Duration::ZERO;
        }
    }

    pub fn update(&mut self, policy: AwakePolicy, is_agent_active: bool, now: Duration) {
        if policy != self.last_policy {
            self.next_disable = Duration::ZERO;
        }
        self.last_policy = policy;
        self.is_requested = policy.should_hold(is_agent_active);
        if self.is_requested {
            self.hold(now);
        } else {
            self.release(now);
        }
    }

    fn keep_unless_off(&mut self) {
        if self.setting.is_disabled() == Some(false) {
            self.forget();
        } else {
            self.owner = Owner::Us;
        }
    }

    fn forget(&mut self) {
        self.owner = Owner::Nobody;
        self.next_allow = Duration::ZERO;
        if let Err(error) = self.marker.clear() {
            self.last_error = Some(format!("disablesleep marker: {error}"));
        }
    }

    fn hold(&mut self, now: Duration) {
        self.last_error = None;
        if !self.is_allowed || self.setting.is_change_running() {
            return;
        }
        let is_disabled = self.setting.is_disabled();
        match (self.owner, is_disabled) {
            (Owner::Us | Owner::Unsettled, Some(true) | None) => self.owner = Owner::Us,
            (Owner::Us, Some(false)) => {
                if now >= self.next_reset_note {
                    self.next_reset_note = now.saturating_add(NOTE_INTERVAL);
                    self.note("disablesleep was reset by another program and is set again");
                }
                self.disable(now);
            }
            (Owner::Unsettled, Some(false)) => self.disable(now),
            (Owner::Nobody | Owner::Other, Some(true)) => {
                if self.owner != Owner::Other {
                    self.owner = Owner::Other;
                    self.note("disablesleep is already on, set by another program");
                }
            }
            (Owner::Nobody | Owner::Other, Some(false) | None) => {
                self.owner = Owner::Nobody;
                if is_disabled.is_none() && now >= self.next_disable {
                    self.note("disablesleep could not be read and is set");
                }
                self.disable(now);
            }
        }
    }

    fn disable(&mut self, now: Duration) {
        if now < self.next_disable {
            return;
        }
        let next_try = now.saturating_add(self.setting.retry_pause());
        if let Err(error) = self.marker.set() {
            self.owner = Owner::Nobody;
            self.next_disable = next_try;
            self.last_error = Some(format!("disablesleep marker: {error}"));
            return;
        }
        match self.setting.set_disabled(true) {
            Ok(()) => {
                self.owner = Owner::Us;
                self.next_disable = Duration::ZERO;
            }
            Err(error) => {
                self.next_disable = next_try;
                match error {
                    ChangeError::Refused(_) => self.keep_unless_off(),
                    ChangeError::Uncertain(_) => self.owner = Owner::Unsettled,
                }
                self.last_error = Some(format!("disablesleep: {error}"));
            }
        }
    }

    fn release(&mut self, now: Duration) {
        self.last_error = None;
        self.next_disable = Duration::ZERO;
        match self.owner {
            Owner::Nobody => {}
            Owner::Other => self.owner = Owner::Nobody,
            Owner::Us | Owner::Unsettled if self.setting.is_change_running() => {}
            Owner::Us if self.setting.is_disabled() == Some(false) => self.forget(),
            Owner::Us | Owner::Unsettled => self.allow(now),
        }
    }

    fn allow(&mut self, now: Duration) {
        if now < self.next_allow {
            return;
        }
        match self.setting.set_disabled(false) {
            Ok(()) => self.forget(),
            Err(error) => {
                self.next_allow = now.saturating_add(ALLOW_PAUSE);
                if matches!(error, ChangeError::Uncertain(_)) {
                    self.owner = Owner::Unsettled;
                }
                self.last_error = Some(format!("disablesleep: {error}"));
            }
        }
    }

    pub fn close(&mut self) -> Result<(), String> {
        let deadline = self.setting.elapsed() + CLOSE_LIMIT;
        loop {
            self.release(Duration::MAX);
            if self.owner == Owner::Nobody {
                return Ok(());
            }
            if self.setting.elapsed() >= deadline {
                let error = self.last_error.take();
                return Err(error.unwrap_or_else(|| "an earlier pmset still runs".into()));
            }
            self.setting.wait(CLOSE_INTERVAL);
        }
    }
}
