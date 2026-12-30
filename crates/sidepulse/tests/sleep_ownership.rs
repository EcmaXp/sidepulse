use std::sync::{Arc, Mutex};

use sidepulse::awake::{ClosedLidAwake, SystemSleep};
use sidepulse_core::AwakePolicy::{Agents, Always, Never};

#[derive(Default)]
struct Computer {
    is_sleep_disabled: bool,
    is_marked_as_ours: bool,
    has_helper: bool,
    is_failing: bool,
    calls: Vec<bool>,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Computer>>);

impl Shared {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Computer {
            has_helper: true,
            ..Computer::default()
        })))
    }

    fn controller(&self) -> ClosedLidAwake {
        ClosedLidAwake::new(Box::new(self.clone()))
    }

    fn set(&self, change: impl FnOnce(&mut Computer)) {
        change(&mut self.0.lock().unwrap());
    }

    fn is_sleep_disabled(&self) -> bool {
        self.0.lock().unwrap().is_sleep_disabled
    }

    fn calls(&self) -> Vec<bool> {
        self.0.lock().unwrap().calls.clone()
    }
}

impl SystemSleep for Shared {
    fn is_helper_installed(&mut self) -> bool {
        self.0.lock().unwrap().has_helper
    }

    fn is_disabled(&mut self) -> Option<bool> {
        Some(self.is_sleep_disabled())
    }

    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), String> {
        let mut computer = self.0.lock().unwrap();
        computer.calls.push(is_disabled);
        if computer.is_failing {
            return Err("no helper".into());
        }
        computer.is_sleep_disabled = is_disabled;
        computer.is_marked_as_ours = is_disabled;
        Ok(())
    }

    fn was_left_disabled_by_us(&mut self) -> bool {
        let computer = self.0.lock().unwrap();
        computer.is_marked_as_ours && computer.is_sleep_disabled
    }

    fn sleep_display(&mut self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn work_disables_sleep_once_and_the_end_of_work_allows_it_again() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    for _ in 0..3 {
        lid.update(Agents, true);
    }
    assert!(lid.is_held_by_us());
    for _ in 0..3 {
        lid.update(Agents, false);
    }
    assert_eq!(computer.calls(), [true, false]);
}

#[test]
fn an_idle_service_never_touches_the_setting() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.update(Agents, false);
    lid.update(Never, true);
    lid.set_allowed(false);
    lid.set_allowed(true);
    lid.release();
    assert!(computer.calls().is_empty());
}

#[test]
fn a_setting_that_someone_else_made_is_used_and_never_taken_back() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_sleep_disabled = true);
    let mut lid = computer.controller();
    lid.update(Agents, true);
    assert!(lid.is_sleep_disabled());
    assert!(!lid.is_held_by_us());
    lid.update(Agents, false);
    lid.release();
    assert!(computer.calls().is_empty());
    assert!(computer.is_sleep_disabled());
}

#[test]
fn work_goes_on_when_someone_else_takes_their_setting_back() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_sleep_disabled = true);
    let mut lid = computer.controller();
    lid.update(Agents, true);
    computer.set(|computer| computer.is_sleep_disabled = false);
    lid.update(Agents, true);
    assert!(lid.is_held_by_us());
    assert_eq!(computer.calls(), [true]);
}

#[test]
fn a_service_after_a_crash_takes_over_the_setting_that_it_had_made() {
    let computer = Shared::new();
    let mut crashed = computer.controller();
    crashed.update(Agents, true);
    std::mem::forget(crashed);

    let mut working = computer.controller();
    assert!(working.is_held_by_us());
    working.update(Agents, true);
    assert_eq!(computer.calls(), [true]);
    std::mem::forget(working);

    let mut idle = computer.controller();
    idle.update(Agents, false);
    assert_eq!(computer.calls(), [true, false]);
    assert!(!computer.is_sleep_disabled());
}

#[test]
fn a_failed_release_is_remembered_and_tried_again() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.update(Always, true);
    computer.set(|computer| computer.is_failing = true);
    lid.update(Agents, false);
    assert!(lid.is_held_by_us());
    assert_eq!(lid.last_error.as_deref(), Some("disablesleep: no helper"));
    computer.set(|computer| computer.is_failing = false);
    lid.update(Agents, false);
    assert!(!lid.is_held_by_us());
    assert_eq!(computer.calls(), [true, false, false]);
}

#[test]
fn a_helper_that_fails_is_asked_once_for_each_period_of_work() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_failing = true);
    let mut lid = computer.controller();
    for _ in 0..5 {
        lid.update(Agents, true);
    }
    assert_eq!(computer.calls(), [true]);
    lid.update(Agents, false);
    lid.update(Agents, true);
    assert_eq!(computer.calls(), [true, true]);
}

#[test]
fn without_the_helper_nothing_is_tried() {
    let computer = Shared::new();
    computer.set(|computer| computer.has_helper = false);
    let mut lid = computer.controller();
    lid.update(Always, true);
    assert!(lid.is_requested);
    assert!(!lid.is_sleep_disabled());
    assert!(computer.calls().is_empty());
}
