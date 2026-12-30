use sidepulse_core::AwakePolicy;

pub trait AwakeAssertion: Send {
    fn hold(&mut self) -> Result<(), String>;
    fn release(&mut self);
    fn is_held(&mut self) -> bool;
}

pub trait SystemSleep: Send {
    fn is_helper_installed(&mut self) -> bool;
    fn is_disabled(&mut self) -> Option<bool>;
    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), String>;
    fn was_left_disabled_by_us(&mut self) -> bool;
    fn sleep_display(&mut self) -> Result<(), String>;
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

pub struct ClosedLidAwake {
    sleep: Box<dyn SystemSleep>,
    is_allowed: bool,
    is_ours: bool,
    is_foreign: bool,
    has_failed: bool,
    last_policy: AwakePolicy,
    pub is_requested: bool,
    pub last_error: Option<String>,
}

impl ClosedLidAwake {
    pub fn new(mut sleep: Box<dyn SystemSleep>) -> Self {
        let is_allowed = sleep.is_helper_installed();
        let is_ours = sleep.was_left_disabled_by_us();
        Self {
            sleep,
            is_allowed,
            is_ours,
            is_foreign: false,
            has_failed: false,
            last_policy: AwakePolicy::Never,
            is_requested: false,
            last_error: None,
        }
    }

    pub fn is_held_by_us(&self) -> bool {
        self.is_ours
    }

    pub fn is_sleep_disabled(&self) -> bool {
        self.is_ours || self.is_foreign
    }

    pub fn is_helper_installed(&mut self) -> bool {
        self.sleep.is_helper_installed()
    }

    pub fn sleep_display(&mut self) -> Result<(), String> {
        self.sleep.sleep_display()
    }

    pub fn set_allowed(&mut self, is_allowed: bool) {
        if self.is_allowed != is_allowed {
            if !is_allowed {
                self.release();
            }
            self.is_allowed = is_allowed;
            self.has_failed = false;
        }
    }

    pub fn update(&mut self, policy: AwakePolicy, is_agent_active: bool) {
        if policy != self.last_policy {
            self.has_failed = false;
        }
        self.last_policy = policy;
        self.is_requested = policy.should_hold(is_agent_active);
        if self.is_requested {
            self.hold();
        } else {
            self.release();
        }
    }

    fn hold(&mut self) {
        self.last_error = None;
        self.is_foreign = false;
        if self.is_ours || !self.is_allowed {
            return;
        }
        if self.sleep.is_disabled() == Some(true) {
            self.is_foreign = true;
            return;
        }
        if self.has_failed {
            return;
        }
        match self.sleep.set_disabled(true) {
            Ok(()) => self.is_ours = true,
            Err(error) => {
                self.has_failed = true;
                self.last_error = Some(format!("disablesleep: {error}"));
            }
        }
    }

    pub fn release(&mut self) {
        self.last_error = None;
        self.is_foreign = false;
        self.has_failed = false;
        if self.is_ours {
            match self.sleep.set_disabled(false) {
                Ok(()) => self.is_ours = false,
                Err(error) => self.last_error = Some(format!("disablesleep: {error}")),
            }
        }
    }
}
