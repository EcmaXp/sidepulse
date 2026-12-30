use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sidepulse::launch::{Job, LaunchControl, LaunchRequest, Launcher, Outcome};

const PLIST: &str = "/home/Library/LaunchAgents/org.nix-community.home.sidepulse-service.plist";
const PRINT: &str = "print gui/501/org.nix-community.home.sidepulse-service";
const BOOTOUT: &str = "bootout gui/501/org.nix-community.home.sidepulse-service";
const BOOTSTRAP: &str =
    "bootstrap gui/501 /home/Library/LaunchAgents/org.nix-community.home.sidepulse-service.plist";
const MENU_BAR_PLIST: &str =
    "/home/Library/LaunchAgents/org.nix-community.home.sidepulse-status-bar.plist";
const NOT_FOUND: i32 = 113;
const REFUSED: i32 = 5;

struct Launchd {
    is_installed: bool,
    is_loaded: bool,
    lid: Result<Option<bool>, String>,
    unload_code: i32,
    is_ending: bool,
    prints_until_end: usize,
    failed_prints: usize,
    refused_loads: usize,
    is_silent: bool,
    now: Duration,
    lines: Vec<String>,
}

impl Default for Launchd {
    fn default() -> Self {
        Self {
            is_installed: true,
            is_loaded: true,
            lid: Ok(Some(false)),
            unload_code: 0,
            is_ending: false,
            prints_until_end: 0,
            failed_prints: 0,
            refused_loads: 0,
            is_silent: false,
            now: Duration::ZERO,
            lines: Vec::new(),
        }
    }
}

impl Launchd {
    fn print(&mut self) -> Result<i32, String> {
        if self.is_ending && self.failed_prints > 0 {
            self.failed_prints -= 1;
            return Err("launchctl was ended".into());
        }
        if self.is_ending && self.prints_until_end == 0 {
            self.is_loaded = false;
            self.is_ending = false;
        }
        if self.is_ending {
            self.prints_until_end -= 1;
        }
        Ok(if self.is_loaded { 0 } else { NOT_FOUND })
    }

    fn unload(&mut self) -> i32 {
        self.is_ending = self.unload_code != REFUSED;
        self.unload_code
    }

    fn load(&mut self) -> i32 {
        if self.is_loaded || self.refused_loads > 0 {
            self.refused_loads = self.refused_loads.saturating_sub(1);
            return REFUSED;
        }
        self.is_loaded = true;
        0
    }
}

#[derive(Clone)]
struct FakeControl(Arc<Mutex<Launchd>>);

impl LaunchControl for FakeControl {
    fn run(&mut self, request: &LaunchRequest) -> Result<i32, String> {
        let mut launchd = self.0.lock().unwrap();
        launchd.lines.push(request.arguments().join(" "));
        match request {
            LaunchRequest::Print(_) => launchd.print(),
            LaunchRequest::Unload(_) => Ok(launchd.unload()),
            LaunchRequest::Load(_) => Ok(launchd.load()),
        }
    }

    fn is_answering(&mut self) -> bool {
        let launchd = self.0.lock().unwrap();
        launchd.is_loaded && !launchd.is_silent
    }

    fn is_file(&mut self, path: &Path) -> bool {
        let is_installed = self.0.lock().unwrap().is_installed;
        is_installed && [PLIST, MENU_BAR_PLIST].map(Path::new).contains(&path)
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        self.0.lock().unwrap().lid.clone()
    }

    fn elapsed(&mut self) -> Duration {
        self.0.lock().unwrap().now
    }

    fn wait(&mut self, time: Duration) {
        self.0.lock().unwrap().now += time;
    }
}

fn find_job(job: Job, launchd: Launchd) -> (Option<Launcher>, FakeControl) {
    let control = FakeControl(Arc::new(Mutex::new(launchd)));
    let found = Launcher::find(Box::new(control.clone()), job, Path::new("/home"), 501);
    (found, control)
}

fn find(launchd: Launchd) -> (Option<Launcher>, FakeControl) {
    find_job(Job::Service, launchd)
}

fn launcher(launchd: Launchd) -> (Launcher, FakeControl) {
    let (launcher, control) = find(launchd);
    control.0.lock().unwrap().lines.clear();
    (launcher.unwrap(), control)
}

fn lines(control: &FakeControl) -> Vec<String> {
    control.0.lock().unwrap().lines.clone()
}

fn now(control: &FakeControl) -> Duration {
    control.0.lock().unwrap().now
}

#[test]
fn without_a_launch_agent_nothing_is_asked() {
    let (launcher, control) = find(Launchd {
        is_installed: false,
        ..Launchd::default()
    });
    assert!(launcher.is_none());
    assert_eq!(lines(&control), Vec::<String>::new());
    let (launcher, _) = find(Launchd::default());
    assert_eq!(launcher.unwrap().agent().path, Path::new(PLIST));
}

#[test]
fn a_status_only_asks() {
    for (is_loaded, is_silent, expected) in [
        (true, false, Outcome::Running),
        (true, true, Outcome::Silent),
        (false, false, Outcome::NotRunning),
    ] {
        let (mut launcher, control) = launcher(Launchd {
            is_loaded,
            is_silent,
            ..Launchd::default()
        });
        assert_eq!(launcher.status(), Ok(expected));
        assert_eq!(lines(&control), [PRINT]);
        assert_eq!(expected.label() == "running", expected == Outcome::Running);
        assert!(!expected.label().is_empty());
    }
}

#[test]
fn an_answer_that_nobody_knows_changes_nothing() {
    let (mut launcher, control) = launcher(Launchd {
        failed_prints: 3,
        ..Launchd::default()
    });
    control.0.lock().unwrap().is_ending = true;
    assert!(launcher.status().is_err());
    assert!(launcher.stop(true).is_err());
    assert!(launcher.start().is_err());
    assert_eq!(lines(&control), [PRINT; 3]);
}

#[test]
fn a_running_service_is_not_started_again() {
    for (is_silent, expected) in [(false, Outcome::AlreadyRunning), (true, Outcome::Silent)] {
        let (mut launcher, control) = launcher(Launchd {
            is_silent,
            ..Launchd::default()
        });
        assert_eq!(launcher.start(), Ok(expected));
        assert_eq!(lines(&control), [PRINT]);
    }
}

#[test]
fn a_start_tries_again_while_launchd_still_refuses() {
    let (mut launcher, control) = launcher(Launchd {
        is_loaded: false,
        refused_loads: 2,
        ..Launchd::default()
    });
    assert_eq!(launcher.start(), Ok(Outcome::Started));
    let lines = lines(&control);
    let loads = lines.iter().filter(|line| *line == BOOTSTRAP);
    assert_eq!(loads.count(), 3);
}

#[test]
fn a_start_without_a_service_that_answers_is_an_error() {
    for (refused_loads, is_silent, reason) in [
        (usize::MAX, false, "bootstrap ended with 5"),
        (0, true, "does not answer"),
    ] {
        let (mut launcher, control) = launcher(Launchd {
            is_loaded: false,
            refused_loads,
            is_silent,
            ..Launchd::default()
        });
        let error = launcher.start().unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("told to end"));
        assert_eq!(now(&control), Duration::from_secs(20));
    }
}

#[test]
fn nothing_ends_the_service_while_the_lid_is_closed_or_unknown() {
    for lid in [Ok(Some(true)), Err("no lid sensor".to_owned())] {
        let (mut launcher, control) = launcher(Launchd {
            lid,
            ..Launchd::default()
        });
        for result in [launcher.stop(false), launcher.restart(false)] {
            assert!(result.unwrap_err().contains("--lid-closed"));
        }
        assert_eq!(lines(&control), [PRINT; 2]);
    }
}

#[test]
fn the_flag_ends_the_service_behind_a_closed_lid() {
    for (lid, flag) in [
        (Ok(Some(true)), true),
        (Ok(Some(false)), false),
        (Ok(None), false),
    ] {
        let (mut launcher, control) = launcher(Launchd {
            lid,
            ..Launchd::default()
        });
        assert_eq!(launcher.stop(flag), Ok(Outcome::Stopped));
        assert_eq!(lines(&control), [PRINT, BOOTOUT, PRINT]);
    }
}

#[test]
fn a_stop_waits_until_the_service_has_ended() {
    let (mut slow, control) = launcher(Launchd {
        unload_code: 36,
        prints_until_end: 100,
        ..Launchd::default()
    });
    assert_eq!(slow.stop(false), Ok(Outcome::Stopped));
    assert!(now(&control) >= Duration::from_secs(24));
    let (mut endless, control) = launcher(Launchd {
        prints_until_end: usize::MAX,
        ..Launchd::default()
    });
    let error = endless.restart(false).unwrap_err();
    assert!(error.contains("in time") && error.contains("told to end"));
    assert_eq!(now(&control), Duration::from_secs(45));
    assert!(!lines(&control).contains(&BOOTSTRAP.to_owned()));
}

#[test]
fn a_service_that_launchd_keeps_is_not_said_to_have_ended() {
    let (mut launcher, control) = launcher(Launchd {
        unload_code: REFUSED,
        ..Launchd::default()
    });
    let error = launcher.restart(false).unwrap_err();
    assert!(error.contains("ended with 5: the service still runs"));
    assert_eq!(lines(&control), [PRINT, BOOTOUT, PRINT]);
}

#[test]
fn a_restart_loads_the_service_only_after_the_old_one_has_ended() {
    let (mut running, control) = launcher(Launchd {
        prints_until_end: 2,
        ..Launchd::default()
    });
    assert_eq!(running.restart(false), Ok(Outcome::Restarted));
    let expected = [PRINT, BOOTOUT, PRINT, PRINT, PRINT, PRINT, BOOTSTRAP, PRINT];
    assert_eq!(lines(&control), expected);
    let (mut stopped, _) = launcher(Launchd {
        is_loaded: false,
        lid: Ok(Some(true)),
        ..Launchd::default()
    });
    assert_eq!(stopped.stop(false), Ok(Outcome::NotRunning));
    assert_eq!(stopped.restart(false), Ok(Outcome::Started));
}

#[test]
fn a_restart_goes_on_when_launchctl_fails_after_the_end() {
    let (mut launcher, control) = launcher(Launchd {
        failed_prints: 4,
        refused_loads: 3,
        ..Launchd::default()
    });
    assert_eq!(launcher.restart(false), Ok(Outcome::Restarted));
    assert!(lines(&control).contains(&BOOTSTRAP.to_owned()));
}

#[test]
fn a_restart_that_fails_says_that_the_mac_may_sleep() {
    let (mut launcher, _) = launcher(Launchd {
        refused_loads: usize::MAX,
        ..Launchd::default()
    });
    let error = launcher.restart(false).unwrap_err();
    assert!(error.starts_with("launchctl bootstrap ended with 5. "));
    assert!(error.contains("this Mac may sleep now"));
}

#[test]
fn the_menu_bar_restarts_behind_a_closed_lid_and_never_touches_the_service() {
    let (launcher, control) = find_job(
        Job::MenuBar,
        Launchd {
            lid: Ok(Some(true)),
            ..Launchd::default()
        },
    );
    let mut launcher = launcher.unwrap();
    assert_eq!(launcher.agent().path, Path::new(MENU_BAR_PLIST));
    assert_eq!(launcher.status(), Ok(Outcome::Running));
    assert_eq!(launcher.restart(false), Ok(Outcome::Restarted));
    let lines = lines(&control);
    assert_eq!(lines.len(), 7);
    for line in lines {
        assert!(line.contains("sidepulse-status-bar"), "{line}");
        assert!(!line.contains("sidepulse-service"), "{line}");
    }
}
