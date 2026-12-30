use std::sync::{Arc, Mutex};
use std::time::Duration;

use sidepulse::awake::{ChangeError, ClosedLidAwake, Marker, Owner, SleepSetting};
use sidepulse::mac::switch::{PowerPrograms, Request, Running, SleepSwitch};
use sidepulse_core::AwakePolicy;

#[derive(Default)]
struct Computer {
    is_without_helper: bool,
    now: Duration,
    value: Option<bool>,
    started: Vec<Request>,
    ends_at: Option<Duration>,
    result: Option<String>,
    applies_at: Option<Duration>,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Computer>>);

struct Program(Shared);

impl Running for Program {
    fn result(&mut self) -> Option<Result<(), String>> {
        let computer = self.0.0.lock().unwrap();
        if computer.ends_at.is_none_or(|end| computer.now < end) {
            return None;
        }
        Some(computer.result.clone().map_or(Ok(()), Err))
    }
}

impl PowerPrograms for Shared {
    fn start(&mut self, request: Request) -> Result<Box<dyn Running>, String> {
        self.0.lock().unwrap().started.push(request);
        Ok(Box::new(Program(self.clone())))
    }

    fn is_helper_installed(&mut self) -> bool {
        !self.0.lock().unwrap().is_without_helper
    }

    fn is_sleep_disabled(&mut self) -> Option<bool> {
        let computer = self.0.lock().unwrap();
        let is_applied = computer.applies_at.is_some_and(|at| computer.now >= at);
        computer.value.map(|value| value != is_applied)
    }

    fn elapsed(&mut self) -> Duration {
        self.0.lock().unwrap().now
    }

    fn wait(&mut self, time: Duration) {
        self.0.lock().unwrap().now += time;
    }
}

fn switch(computer: Computer) -> (Shared, SleepSwitch) {
    let shared = Shared(Arc::new(Mutex::new(computer)));
    (shared.clone(), SleepSwitch::new(Box::new(shared)))
}

const fn ms(milliseconds: u64) -> Option<Duration> {
    Some(Duration::from_millis(milliseconds))
}

#[test]
fn only_three_command_lines_exist() {
    let lines = [
        Request::AllowSleep,
        Request::DisableSleep,
        Request::SleepDisplay,
    ]
    .map(|request| request.command_line().join(" "));
    assert_eq!(
        lines,
        [
            "/usr/bin/sudo -n /usr/bin/pmset -a disablesleep 0",
            "/usr/bin/sudo -n /usr/bin/pmset -a disablesleep 1",
            "/usr/bin/pmset displaysleepnow",
        ]
    );
}

#[test]
fn a_change_ends_only_when_the_value_is_there() {
    let (computer, mut switch) = switch(Computer {
        value: Some(false),
        ends_at: ms(100),
        applies_at: ms(500),
        ..Computer::default()
    });
    assert_eq!(switch.set_disabled(true), Ok(()));
    let computer = computer.0.lock().unwrap();
    assert_eq!(computer.now, Duration::from_millis(500));
    assert_eq!(computer.started, [Request::DisableSleep]);
}

#[test]
fn a_change_without_an_effect_is_an_error_after_the_time_limit() {
    let (computer, mut switch) = switch(Computer {
        value: Some(true),
        ends_at: ms(100),
        ..Computer::default()
    });
    assert!(matches!(
        switch.set_disabled(false),
        Err(ChangeError::Uncertain(_))
    ));
    assert!(!switch.is_change_running());
    let computer = computer.0.lock().unwrap();
    assert_eq!(computer.now, Duration::from_secs(3));
    assert_eq!(computer.started, [Request::AllowSleep]);
}

#[test]
fn a_value_that_cannot_be_read_does_not_hold_a_change_up() {
    let (computer, mut switch) = switch(Computer {
        ends_at: ms(100),
        ..Computer::default()
    });
    assert_eq!(switch.set_disabled(true), Ok(()));
    assert_eq!(computer.0.lock().unwrap().now, Duration::from_millis(100));
}

#[test]
fn a_program_that_fails_gives_its_reason() {
    let (_, mut switch) = switch(Computer {
        value: Some(false),
        ends_at: ms(0),
        result: Some("a password is required".into()),
        ..Computer::default()
    });
    assert_eq!(
        switch.set_disabled(true),
        Err(ChangeError::Refused("a password is required".into()))
    );
    assert!(!switch.is_change_running());
}

#[test]
fn a_program_that_hangs_is_left_alone_and_no_second_one_is_started() {
    let (computer, mut switch) = switch(Computer {
        value: Some(false),
        ..Computer::default()
    });
    assert!(matches!(
        switch.set_disabled(true),
        Err(ChangeError::Uncertain(_))
    ));
    assert_eq!(computer.0.lock().unwrap().now, Duration::from_secs(3));
    assert!(switch.is_change_running());
    assert!(switch.set_disabled(false).is_err());
    assert_eq!(computer.0.lock().unwrap().started, [Request::DisableSleep]);

    computer.0.lock().unwrap().ends_at = ms(3000);
    assert!(!switch.is_change_running());
    computer.0.lock().unwrap().applies_at = ms(3000);
    assert_eq!(switch.set_disabled(true), Ok(()));
}

#[test]
fn a_display_request_that_hangs_is_not_repeated() {
    let (computer, mut switch) = switch(Computer::default());
    assert!(switch.sleep_display().is_err());
    assert!(switch.sleep_display().is_err());
    assert!(!switch.is_change_running());
    assert_eq!(computer.0.lock().unwrap().now, Duration::from_secs(3));
    assert_eq!(computer.0.lock().unwrap().started, [Request::SleepDisplay]);
    computer.0.lock().unwrap().ends_at = ms(0);
    assert_eq!(switch.sleep_display(), Ok(()));
}

#[derive(Default)]
struct Note(bool);

impl Marker for Note {
    fn is_set(&mut self) -> bool {
        self.0
    }

    fn set(&mut self) -> Result<(), String> {
        self.0 = true;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.0 = false;
        Ok(())
    }
}

#[test]
fn the_owner_of_the_setting_works_through_the_switch() {
    let (computer, switch) = switch(Computer {
        value: Some(false),
        ends_at: ms(0),
        applies_at: ms(100),
        ..Computer::default()
    });
    let mut lid = ClosedLidAwake::new(Box::new(switch), Box::<Note>::default());
    lid.update(AwakePolicy::Always, false, Duration::ZERO);
    assert_eq!(lid.owner(), Owner::Us);

    {
        let mut computer = computer.0.lock().unwrap();
        computer.result = Some("no".into());
    }
    let before = computer.0.lock().unwrap().now;
    assert!(lid.close().is_err());
    let computer = computer.0.lock().unwrap();
    assert_eq!(computer.now, before + Duration::from_secs(6));
    assert_eq!(computer.started[0], Request::DisableSleep);
    assert!(
        computer.started[1..]
            .iter()
            .all(|request| *request == Request::AllowSleep)
    );
}

#[test]
fn a_value_that_is_already_on_or_a_missing_helper_starts_no_program() {
    for (value, is_without_helper) in [(true, false), (false, true)] {
        let (computer, switch) = switch(Computer {
            value: Some(value),
            is_without_helper,
            ..Computer::default()
        });
        let mut lid = ClosedLidAwake::new(Box::new(switch), Box::<Note>::default());
        lid.update(AwakePolicy::Always, false, Duration::ZERO);
        assert_ne!(lid.owner(), Owner::Us);
        assert!(computer.0.lock().unwrap().started.is_empty());
    }
}
