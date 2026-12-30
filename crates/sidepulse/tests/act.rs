use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{RecordedLeds, outputs};
use serde_json::{Value, json};
use sidepulse::awake::AwakeAssertion;
use sidepulse::endpoint::first_answering;
use sidepulse::rehearsal;
use sidepulse::runtime::{Mac, Runtime, Sensors, SleepReading, Temperatures};
use sidepulse::service::Service;
use sidepulse::user_files::UserFiles;
use sidepulse_device::battery_diagnostics::BatterySnapshot;
use tempfile::tempdir;

mod common;

struct QuietSensors;

impl Sensors for QuietSensors {
    fn battery(&mut self, _full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String> {
        Ok(BatterySnapshot::default())
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        Ok(Some(false))
    }

    fn is_external_display_active(&mut self) -> Option<bool> {
        Some(false)
    }

    fn sleep(&mut self) -> SleepReading {
        SleepReading::default()
    }

    fn temperatures(&mut self) -> Temperatures {
        Temperatures::default()
    }
}

#[derive(Clone, Default)]
struct Held(Arc<Mutex<Vec<&'static str>>>);

impl AwakeAssertion for Held {
    fn hold(&mut self) -> Result<(), String> {
        self.0.lock().unwrap().push("hold");
        Ok(())
    }

    fn release(&mut self) {
        self.0.lock().unwrap().push("release");
    }

    fn is_held(&mut self) -> bool {
        self.0.lock().unwrap().last() == Some(&"hold")
    }
}

fn ask(service: &Service, request: &Value) -> Value {
    service.answer(request.to_string().as_bytes())
}

#[test]
fn an_acting_service_follows_the_agents_until_it_is_stopped() {
    let outputs = outputs(RecordedLeds::default());
    let (service, signals) = Service::new("test", Arc::clone(&outputs));
    let held = Held::default();
    let mac = Mac {
        assertion: Box::new(held.clone()),
        ..rehearsal::mac(Box::new(QuietSensors))
    };
    let mut runtime = Runtime::new(outputs, mac);
    let report =
        json!({"v": 1, "type": "program_status", "scope": "s", "status": {"state": "working"}});
    assert_eq!(ask(&service, &report)["ok"], true);

    let mut rounds = 0;
    let result = service.act(&mut runtime, &signals, Path::new("/nonexistent"), || {
        rounds += 1;
        if rounds == 2 {
            let state = ask(&service, &json!({"v": 1, "type": "get_state"}));
            assert_eq!(state["runtime"]["keep_awake_active"], true);
            assert_eq!(state["runtime"]["closed_lid_awake_owner"], "sidepulse");
            assert_eq!(
                ask(&service, &json!({"v": 1, "type": "service_stop"}))["ok"],
                true
            );
        }
        Ok(())
    });
    assert!(result.is_ok());
    assert_eq!(rounds, 2);
    drop(runtime);
    assert_eq!(*held.0.lock().unwrap(), ["hold", "release"]);
}

#[test]
fn a_service_ends_when_another_one_owns_its_socket() {
    let outputs = outputs(RecordedLeds::default());
    let (service, signals) = Service::new("test", Arc::clone(&outputs));
    let mut runtime = Runtime::new(outputs, rehearsal::mac(Box::new(QuietSensors)));
    let result = service.act(&mut runtime, &signals, Path::new("/nonexistent"), || {
        Err(io::ErrorKind::AddrInUse.into())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AddrInUse);
}

#[test]
fn a_service_that_answers_is_found_and_an_abandoned_socket_is_not() {
    let home = tempdir().unwrap();
    let [missing, abandoned, live] = ["m", "a", "l"].map(|name| home.path().join(name));
    drop(UnixListener::bind(&abandoned).unwrap());
    let _listener = UnixListener::bind(&live).unwrap();
    let found = |sockets: &[&PathBuf]| first_answering(sockets.iter().map(|path| (*path).clone()));
    assert_eq!(found(&[&missing, &abandoned]), None);
    assert_eq!(found(&[&missing, &abandoned, &live]), Some(live.clone()));
}

fn files(variables: &[(&str, &str)]) -> io::Result<UserFiles> {
    UserFiles::find(|name| {
        let found = variables.iter().find(|(known, _)| *known == name);
        found.map(|(_, value)| OsString::from(value))
    })
}

#[test]
fn the_files_are_where_python_keeps_them() {
    let home = files(&[("HOME", "/h"), ("XDG_STATE_HOME", "")]).unwrap();
    let state = Path::new("/h/.local/state/sidepulse/agent-monitor");
    let config = Path::new("/h/.config/sidepulse/agent-monitor");
    assert_eq!(home.socket(), state.join("program-status.sock"));
    assert_eq!(home.history(), state.join("status-history.jsonl"));
    assert_eq!(home.settings(), config.join("settings.json"));
    assert_eq!(
        home.device_locks(),
        Path::new("/h/.cache/sidepulse/device-locks")
    );

    let moved = files(&[
        ("HOME", "/h"),
        ("XDG_STATE_HOME", "/s"),
        ("XDG_CONFIG_HOME", "/c"),
    ]);
    let moved = moved.unwrap();
    assert_eq!(
        moved.history(),
        Path::new("/s/sidepulse/agent-monitor/status-history.jsonl")
    );
    assert_eq!(
        moved.settings(),
        Path::new("/c/sidepulse/agent-monitor/settings.json")
    );
    assert!(files(&[]).is_err());
    assert!(files(&[("HOME", "relative")]).is_err());
}

#[test]
fn the_publisher_keeps_its_name() {
    let home = tempdir().unwrap();
    let files = files(&[("HOME", home.path().to_str().unwrap())]).unwrap();
    let id = files.publisher().unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(files.publisher().unwrap(), id);
    let path = home
        .path()
        .join(".config/sidepulse/agent-monitor/publisher-id");
    fs::write(&path, "from-python\n").unwrap();
    assert_eq!(files.publisher().unwrap(), "from-python");
    fs::write(&path, "").unwrap();
    assert!(files.publisher().is_err());
}

#[test]
fn a_tick_comes_once_a_second_however_many_reports_arrive() {
    let outputs = outputs(RecordedLeds::default());
    let (service, signals) = Service::new("test", Arc::clone(&outputs));
    let mut runtime = Runtime::new(outputs, rehearsal::mac(Box::new(QuietSensors)));
    let started = std::time::Instant::now();
    let mut rounds = 0;
    let report =
        json!({"v": 1, "type": "program_status", "scope": "s", "status": {"state": "idle"}});
    let _ = service.act(&mut runtime, &signals, Path::new("/nonexistent"), || {
        rounds += 1;
        for _ in 0..20 {
            ask(&service, &report);
        }
        if rounds == 3 {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    });
    assert!(started.elapsed() >= Duration::from_millis(1900));
}
