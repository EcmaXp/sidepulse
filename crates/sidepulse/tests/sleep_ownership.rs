use std::sync::{Arc, Mutex};
use std::time::Duration;

use sidepulse::awake::{ChangeError, ClosedLidAwake, Marker, Owner, SleepSetting};
use sidepulse_core::AwakePolicy;
use sidepulse_core::AwakePolicy::{Agents, Always, Never};

#[derive(Default)]
struct Computer {
    is_sleep_disabled: bool,
    is_marked: bool,
    is_marker_failing: bool,
    has_helper: bool,
    is_failing: bool,
    is_slow: bool,
    is_change_running: bool,
    is_unreadable: bool,
    calls: Vec<bool>,
    now: Duration,
    works_from: Duration,
    change_ends: Option<Duration>,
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
        ClosedLidAwake::new(Box::new(self.clone()), Box::new(self.clone()))
    }

    fn is_marked(&self) -> bool {
        self.0.lock().unwrap().is_marked
    }

    fn another_program_sets(&self, is_disabled: bool) {
        self.set(|computer| computer.is_sleep_disabled = is_disabled);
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

impl Marker for Shared {
    fn is_set(&mut self) -> bool {
        self.is_marked()
    }

    fn set(&mut self) -> Result<(), String> {
        let mut computer = self.0.lock().unwrap();
        if computer.is_marker_failing {
            return Err("disk full".into());
        }
        computer.is_marked = true;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().is_marked = false;
        Ok(())
    }
}

impl SleepSetting for Shared {
    fn is_helper_installed(&mut self) -> bool {
        self.0.lock().unwrap().has_helper
    }

    fn is_disabled(&mut self) -> Option<bool> {
        let computer = self.0.lock().unwrap();
        (!computer.is_unreadable).then_some(computer.is_sleep_disabled)
    }

    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), ChangeError> {
        let mut computer = self.0.lock().unwrap();
        assert!(computer.is_marked, "the marker comes before the change");
        computer.calls.push(is_disabled);
        if computer.is_slow {
            computer.is_change_running = true;
            return Err(ChangeError::Uncertain("timed out".into()));
        }
        if computer.is_failing || computer.now < computer.works_from {
            return Err(ChangeError::Refused("no helper".into()));
        }
        computer.is_sleep_disabled = is_disabled;
        Ok(())
    }

    fn is_change_running(&mut self) -> bool {
        let computer = self.0.lock().unwrap();
        computer.is_change_running || computer.change_ends.is_some_and(|end| computer.now < end)
    }

    fn elapsed(&mut self) -> Duration {
        self.0.lock().unwrap().now
    }

    fn wait(&mut self, time: Duration) {
        self.0.lock().unwrap().now += time;
    }

    fn sleep_display(&mut self) -> Result<(), String> {
        Ok(())
    }
}

trait AtSecond {
    fn at(&mut self, second: u64, policy: AwakePolicy, is_agent_active: bool);
}

impl AtSecond for ClosedLidAwake {
    fn at(&mut self, second: u64, policy: AwakePolicy, is_agent_active: bool) {
        self.update(policy, is_agent_active, Duration::from_secs(second));
    }
}

#[test]
fn work_disables_sleep_once_and_the_end_of_work_allows_it_again() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    for _ in 0..3 {
        lid.at(0, Agents, true);
    }
    assert_eq!(lid.owner(), Owner::Us);
    for _ in 0..3 {
        lid.at(0, Agents, false);
    }
    assert_eq!(computer.calls(), [true, false]);
}

#[test]
fn an_idle_service_never_touches_the_setting() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, false);
    lid.at(0, Never, true);
    lid.set_allowed(false, Duration::ZERO);
    lid.set_allowed(true, Duration::ZERO);
    lid.close().unwrap();
    assert!(computer.calls().is_empty());
}

#[test]
fn a_setting_that_someone_else_made_is_used_and_never_taken_back() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_sleep_disabled = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    assert!(lid.is_sleep_disabled());
    assert_ne!(lid.owner(), Owner::Us);
    lid.at(0, Agents, false);
    lid.close().unwrap();
    assert!(computer.calls().is_empty());
    assert!(computer.is_sleep_disabled());
}

#[test]
fn work_goes_on_when_someone_else_takes_their_setting_back() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_sleep_disabled = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| computer.is_sleep_disabled = false);
    lid.at(0, Agents, true);
    assert_eq!(lid.owner(), Owner::Us);
    assert_eq!(computer.calls(), [true]);
}

#[test]
fn a_service_after_a_crash_takes_over_the_setting_that_it_had_made() {
    let computer = Shared::new();
    let mut crashed = computer.controller();
    crashed.at(0, Agents, true);
    std::mem::forget(crashed);

    let mut working = computer.controller();
    assert_eq!(working.owner(), Owner::Us);
    working.at(0, Agents, true);
    assert_eq!(computer.calls(), [true]);
    std::mem::forget(working);

    let mut idle = computer.controller();
    idle.at(0, Agents, false);
    assert_eq!(computer.calls(), [true, false]);
    assert!(!computer.is_sleep_disabled());
}

#[test]
fn a_failed_release_is_remembered_and_tried_again_after_a_pause() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Always, true);
    computer.set(|computer| computer.is_failing = true);
    lid.at(1, Agents, false);
    assert_eq!(lid.owner(), Owner::Us);
    assert_eq!(lid.last_error.as_deref(), Some("disablesleep: no helper"));
    computer.set(|computer| computer.is_failing = false);
    lid.at(5, Agents, false);
    assert_eq!(computer.calls(), [true, false]);
    lid.at(6, Agents, false);
    assert_ne!(lid.owner(), Owner::Us);
    assert_eq!(computer.calls(), [true, false, false]);
}

#[test]
fn a_helper_that_fails_is_asked_again_after_a_pause() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_failing = true);
    let mut lid = computer.controller();
    for second in 0..=29 {
        lid.at(second, Agents, true);
    }
    assert_eq!(computer.calls(), [true]);
    lid.at(30, Agents, true);
    assert_eq!(computer.calls(), [true, true]);
    computer.set(|computer| computer.is_failing = false);
    lid.at(60, Agents, true);
    assert_eq!(lid.owner(), Owner::Us);

    let mut lid = computer.controller();
    lid.at(61, Agents, false);
    computer.set(|computer| computer.is_failing = true);
    lid.at(62, Agents, true);
    lid.at(63, Agents, false);
    lid.at(64, Agents, true);
    assert_eq!(computer.calls(), [true, true, true, false, true, true]);
}

#[test]
fn without_the_helper_nothing_is_tried() {
    let computer = Shared::new();
    computer.set(|computer| computer.has_helper = false);
    let mut lid = computer.controller();
    lid.at(0, Always, true);
    assert!(lid.is_requested);
    assert!(!lid.is_sleep_disabled());
    assert!(computer.calls().is_empty());
}

#[test]
fn a_python_service_that_ends_late_does_not_let_the_mac_sleep() {
    let computer = Shared::new();
    let mut crashed = computer.controller();
    crashed.at(0, Agents, true);
    std::mem::forget(crashed);

    let mut lid = computer.controller();
    lid.at(1, Agents, true);
    assert_eq!(computer.calls(), [true]);
    computer.another_program_sets(false);
    lid.at(2, Agents, true);
    assert!(computer.is_sleep_disabled());
    assert_eq!(lid.owner(), Owner::Us);
    assert_eq!(computer.calls(), [true, true]);
    lid.at(3, Agents, false);
    assert!(!computer.is_sleep_disabled());
    assert!(!computer.is_marked());
}

#[test]
fn a_program_that_resets_the_value_again_and_again_is_noted_once_a_minute() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    lid.take_notes();
    let mut notes = Vec::new();
    for second in 1..=120 {
        computer.another_program_sets(false);
        lid.at(second, Agents, true);
        assert!(computer.is_sleep_disabled());
        notes.extend(lid.take_notes().into_iter().map(|_| second));
    }
    assert_eq!(notes, [1, 61]);
}

#[test]
fn a_marker_without_the_value_is_dropped() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_marked = true);
    let lid = computer.controller();
    assert_eq!(lid.owner(), Owner::Nobody);
    assert!(!computer.is_marked());
    assert!(computer.calls().is_empty());
}

#[test]
fn a_value_without_the_marker_belongs_to_someone_else() {
    let computer = Shared::new();
    computer.another_program_sets(true);
    let mut lid = computer.controller();
    for second in 0..5 {
        lid.at(second, Agents, true);
    }
    assert_eq!(lid.owner(), Owner::Other);
    assert_eq!(lid.take_notes().len(), 1);
    assert!(!computer.is_marked());
}

#[test]
fn a_marker_that_cannot_be_written_stops_the_change() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_marker_failing = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    assert!(computer.calls().is_empty());
    assert_eq!(lid.owner(), Owner::Nobody);
    assert_eq!(
        lid.last_error.as_deref(),
        Some("disablesleep marker: disk full")
    );
}

#[test]
fn a_change_that_ends_after_its_time_limit_still_belongs_to_us() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_slow = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    lid.at(1, Agents, true);
    lid.at(2, Agents, false);
    assert_eq!(computer.calls(), [true]);
    assert_eq!(lid.owner(), Owner::Unsettled);
    assert!(computer.is_marked());

    computer.set(|computer| {
        computer.is_slow = false;
        computer.is_change_running = false;
    });
    lid.at(3, Agents, true);
    assert_eq!(lid.owner(), Owner::Us);
    lid.at(4, Agents, false);
    assert_eq!(computer.calls(), [true, true, false]);
    assert!(!computer.is_marked());
}

#[test]
fn an_effect_that_comes_after_the_end_of_the_program_is_not_foreign() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_slow = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| computer.is_change_running = false);
    for second in 1..5 {
        lid.at(second, Agents, true);
        assert_eq!(lid.owner(), Owner::Unsettled);
        assert!(computer.is_marked());
    }
    computer.another_program_sets(true);
    lid.at(5, Agents, true);
    assert_eq!(lid.owner(), Owner::Us);
    assert_eq!(computer.calls(), [true]);
}

#[test]
fn work_that_ends_before_a_late_effect_allows_sleep_explicitly() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_slow = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| {
        computer.is_slow = false;
        computer.is_change_running = false;
    });
    lid.at(1, Agents, false);
    assert_eq!(computer.calls(), [true, false]);
    assert_eq!(lid.owner(), Owner::Nobody);
    assert!(!computer.is_marked());
}

#[test]
fn the_end_of_the_service_tries_the_release_until_it_works() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| computer.works_from = Duration::from_secs(1));
    assert_eq!(lid.close(), Ok(()));
    assert!(!computer.is_sleep_disabled());
    assert!(!computer.is_marked());
    assert_eq!(computer.calls(), [true, false, false, false, false, false]);
}

#[test]
fn a_release_that_never_works_ends_with_an_error_and_keeps_the_marker() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| computer.is_failing = true);
    assert_eq!(lid.close(), Err("disablesleep: no helper".into()));
    assert_eq!(computer.0.lock().unwrap().now, Duration::from_secs(6));
    assert!(computer.is_marked());
}

#[test]
fn the_end_of_the_service_waits_for_a_change_that_still_runs() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_slow = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| {
        computer.is_slow = false;
        computer.is_change_running = false;
        computer.is_sleep_disabled = true;
        computer.change_ends = Some(Duration::from_secs(2));
    });
    assert_eq!(lid.close(), Ok(()));
    assert_eq!(computer.0.lock().unwrap().now, Duration::from_secs(2));
    assert_eq!(computer.calls(), [true, false]);
    assert!(!computer.is_sleep_disabled());
}

#[test]
fn a_reset_that_cannot_be_undone_at_once_is_undone_later() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.set(|computer| {
        computer.is_sleep_disabled = false;
        computer.is_failing = true;
    });
    lid.at(1, Agents, true);
    computer.set(|computer| computer.is_failing = false);
    lid.at(30, Agents, true);
    assert!(!computer.is_sleep_disabled());
    lid.at(31, Agents, true);
    assert!(computer.is_sleep_disabled());
    assert_eq!(lid.owner(), Owner::Us);
}

#[test]
fn a_change_that_failed_without_effect_drops_the_marker() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_failing = true);
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    assert_eq!(lid.owner(), Owner::Nobody);
    assert!(!computer.is_marked());
    assert_eq!(lid.last_error.as_deref(), Some("disablesleep: no helper"));
}

#[test]
fn a_value_that_cannot_be_read_is_set_once_noted_and_released() {
    let computer = Shared::new();
    computer.set(|computer| computer.is_unreadable = true);
    let mut lid = computer.controller();
    for second in 0..5 {
        lid.at(second, Agents, true);
    }
    assert_eq!(lid.owner(), Owner::Us);
    assert_eq!(lid.take_notes().len(), 1);
    lid.at(5, Agents, false);
    assert_eq!(computer.calls(), [true, false]);
    assert!(!computer.is_marked());
}

#[test]
fn a_value_that_someone_else_already_took_back_is_not_set_again_at_the_end() {
    let computer = Shared::new();
    let mut lid = computer.controller();
    lid.at(0, Agents, true);
    computer.another_program_sets(false);
    lid.close().unwrap();
    assert_eq!(computer.calls(), [true]);
    assert!(!computer.is_marked());
}
