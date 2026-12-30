use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{RecordedLeds, outputs};
use serde_json::{Value, json};
use sidepulse::awake::AwakeAssertion;
use sidepulse::endpoint::first_answering;
use sidepulse::outputs::{Device, LedWriter, Now};
use sidepulse::rehearsal;
use sidepulse::runtime::{
    DeviceFinder, Mac, Runtime, Sensors, SleepReading, StartGrace, Temperatures,
};
use sidepulse::service::{Service, own_socket_and_act};
use sidepulse::user_files::UserFiles;
use sidepulse_core::{AgentMode, AggregateStatus, MacSleepSnapshot, MonitorSnapshot};
use sidepulse_device::battery_diagnostics::BatterySnapshot;
use tempfile::tempdir;

mod common;

#[derive(Default)]
struct QuietSensors {
    is_sleep_disabled: Option<bool>,
    battery: BatterySnapshot,
    has_external_display: bool,
}

impl Sensors for QuietSensors {
    fn battery(&mut self, _full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String> {
        Ok(self.battery.clone())
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        Ok(Some(false))
    }

    fn is_external_display_active(&mut self) -> Option<bool> {
        Some(self.has_external_display)
    }

    fn sleep(&mut self) -> SleepReading {
        SleepReading {
            state: MacSleepSnapshot {
                sleep_disabled: self.is_sleep_disabled,
                ..MacSleepSnapshot::default()
            },
            error: None,
        }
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
        ..rehearsal::mac(Box::<QuietSensors>::default())
    };
    let mut runtime = Runtime::new(outputs, mac, StartGrace::LikePython);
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
    let mut runtime = Runtime::new(
        outputs,
        rehearsal::mac(Box::<QuietSensors>::default()),
        StartGrace::LikePython,
    );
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
    let home = files(&[("HOME", "/h"), ("XDG_STATE_HOME", "~/s")]).unwrap();
    assert_eq!(
        home.audit(),
        Path::new("/h/s/sidepulse/agent-monitor/event-status.jsonl")
    );
    let home = files(&[("HOME", "/h"), ("XDG_STATE_HOME", "")]).unwrap();
    let state = Path::new("/h/.local/state/sidepulse/agent-monitor");
    let config = Path::new("/h/.config/sidepulse/agent-monitor");
    assert_eq!(home.socket(), state.join("program-status.sock"));
    assert_eq!(home.history(), state.join("status-history.jsonl"));
    assert_eq!(home.sleep_marker(), state.join("rust-disablesleep"));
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
        moved.sockets(),
        [
            PathBuf::from("/s/sidepulse/agent-monitor/program-status.sock"),
            state.join("program-status.sock"),
        ]
    );
    assert_eq!(home.sockets(), [state.join("program-status.sock")]);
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
    assert_eq!(&id[14..15], "4");
    assert!("89ab".contains(&id[19..20]));
    assert_eq!(files.publisher().unwrap(), id);
    let path = home
        .path()
        .join(".config/sidepulse/agent-monitor/publisher-id");
    let from_python = "0b9f3c1e-6a52-5d0c-9f58-2f6c1d7e8a90";
    fs::write(&path, format!("{from_python}\n")).unwrap();
    assert_eq!(files.publisher().unwrap(), from_python);
    for broken in ["", "name", "0b9f3c1e-6a52"] {
        fs::write(&path, broken).unwrap();
        assert!(files.publisher().is_err());
    }
    let folder = path.parent().unwrap();
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
}

#[test]
fn a_tick_comes_once_a_second_however_many_reports_arrive() {
    let outputs = outputs(RecordedLeds::default());
    let (service, signals) = Service::new("test", Arc::clone(&outputs));
    let mut runtime = Runtime::new(
        outputs,
        rehearsal::mac(Box::<QuietSensors>::default()),
        StartGrace::LikePython,
    );
    let started = Instant::now();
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
    assert!(started.elapsed() < Duration::from_millis(4000));
}

struct WatchedAssertion {
    socket: PathBuf,
    log: Arc<Mutex<Vec<(&'static str, bool)>>>,
    is_held: bool,
}

impl WatchedAssertion {
    fn note(&self, action: &'static str) {
        let answers = UnixStream::connect(&self.socket).is_ok();
        self.log.lock().unwrap().push((action, answers));
    }
}

impl AwakeAssertion for WatchedAssertion {
    fn hold(&mut self) -> Result<(), String> {
        self.note("hold");
        self.is_held = true;
        Ok(())
    }

    fn release(&mut self) {
        self.note("release");
        self.is_held = false;
    }

    fn is_held(&mut self) -> bool {
        self.is_held
    }
}

fn send(socket: &Path, request: &Value) {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(request.to_string().as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.contains("true"), "{reply}");
}

#[test]
fn a_service_owns_its_socket_as_long_as_it_changes_the_mac() {
    let home = tempdir().unwrap();
    let socket = home.path().join("s.sock");
    let log = Arc::new(Mutex::new(Vec::new()));
    let running = thread::spawn({
        let (socket, log) = (socket.clone(), Arc::clone(&log));
        move || {
            let outputs = outputs(RecordedLeds::default());
            own_socket_and_act(&socket, "test", outputs, Path::new("/nonexistent"), || {
                assert!(UnixStream::connect(&socket).is_ok());
                Ok(Mac {
                    assertion: Box::new(WatchedAssertion {
                        socket: socket.clone(),
                        log,
                        is_held: false,
                    }),
                    ..rehearsal::mac(Box::<QuietSensors>::default())
                })
            })
        }
    });
    let started = Instant::now();
    while UnixStream::connect(&socket).is_err() {
        assert!(started.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
    send(
        &socket,
        &json!({"v": 1, "type": "program_status", "scope": "s", "status": {"state": "working"}}),
    );
    while log.lock().unwrap().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
    send(&socket, &json!({"v": 1, "type": "service_stop"}));
    assert!(running.join().unwrap().is_ok());
    assert_eq!(*log.lock().unwrap(), [("hold", true), ("release", true)]);
    assert!(!socket.exists());
}

fn no_agents() -> MonitorSnapshot {
    MonitorSnapshot {
        aggregate: AggregateStatus {
            mode: AgentMode::IdleReady,
            active_count: 0,
            stale_count: 0,
            representative: None,
        },
        statuses: Vec::new(),
        stale_statuses: Vec::new(),
        collected_at: chrono::DateTime::UNIX_EPOCH,
    }
}

fn seconds_awake_after_the_start(
    sensors: QuietSensors,
    grace: StartGrace,
    agents: impl Fn(u64) -> MonitorSnapshot,
) -> Option<u64> {
    let mac = rehearsal::mac(Box::new(sensors));
    let mut runtime = Runtime::new(outputs(RecordedLeds::default()), mac, grace);
    let start = sidepulse::clock::now();
    (0..400)
        .take_while(|second| {
            let now = Now {
                monotonic: start.monotonic + Duration::from_secs(*second),
                ..start
            };
            runtime.tick(&agents(*second), now);
            let view = runtime.view();
            assert_eq!(view["keep_awake_active"], view["closed_lid_awake_active"]);
            view["closed_lid_awake_active"] == true
        })
        .last()
}

#[test]
fn every_start_waits_five_minutes_for_the_agents_before_it_allows_sleep() {
    for is_sleep_disabled in [Some(false), Some(true), None] {
        let sensors = || QuietSensors {
            is_sleep_disabled,
            ..QuietSensors::default()
        };
        let awake = |grace| seconds_awake_after_the_start(sensors(), grace, |_| no_agents());
        assert_eq!(awake(StartGrace::FiveMinutes), Some(299));
        assert_eq!(awake(StartGrace::LikePython), None);
    }
}

#[test]
fn an_agent_that_ends_early_does_not_shorten_the_wait_for_the_others() {
    let agents = |second| {
        let mut snapshot = no_agents();
        if second < 10 {
            snapshot.aggregate.mode = AgentMode::Working;
        }
        snapshot
    };
    let awake =
        seconds_awake_after_the_start(QuietSensors::default(), StartGrace::FiveMinutes, agents);
    assert_eq!(awake, Some(299));
}

#[test]
fn a_low_battery_and_an_external_display_come_before_the_start_grace() {
    let low_battery = QuietSensors {
        battery: battery(5, false),
        ..QuietSensors::default()
    };
    let grace = StartGrace::FiveMinutes;
    assert_eq!(
        seconds_awake_after_the_start(low_battery, grace, |_| no_agents()),
        None
    );

    let at_a_desk = QuietSensors {
        battery: battery(80, true),
        has_external_display: true,
        ..QuietSensors::default()
    };
    let mac = rehearsal::mac(Box::new(at_a_desk));
    let mut runtime = Runtime::new(outputs(RecordedLeds::default()), mac, grace);
    runtime.tick(&no_agents(), sidepulse::clock::now());
    assert_eq!(runtime.view()["closed_lid_awake_active"], false);
    assert_eq!(runtime.view()["keep_awake_active"], true);
}

fn battery(percent: i32, is_plugged: bool) -> BatterySnapshot {
    BatterySnapshot {
        percent,
        is_plugged,
        battery_present: true,
        ..BatterySnapshot::default()
    }
}

fn five_devices() -> Vec<Device> {
    (1..=5)
        .map(|number| Device {
            root: format!("/dev/sidepulse-usb/Dot-001-00{number}"),
            target: format!("/dev/sidepulse-usb/Dot-001-00{number}"),
            device_id: Some(format!("sidepulse:DOT-{number}")),
            serial: format!("DOT-{number}"),
            ..common::dot()
        })
        .collect()
}

#[derive(Clone, Default)]
struct SlowLeds(Arc<Mutex<Vec<String>>>);

const SLOW_WRITE: Duration = Duration::from_millis(400);

impl LedWriter for SlowLeds {
    fn write(&mut self, _program: &str, target: &str) -> Result<String, String> {
        self.0.lock().unwrap().push(target.to_owned());
        thread::sleep(SLOW_WRITE);
        Ok(target.to_owned())
    }
}

impl SlowLeds {
    fn wait_for_a_write(&self) {
        let started = Instant::now();
        while self.0.lock().unwrap().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

struct FoundOnce(Option<Vec<Device>>);

impl DeviceFinder for FoundOnce {
    fn changed_devices(&mut self) -> Option<Result<Vec<Device>, String>> {
        self.0.take().map(Ok)
    }

    fn keep_alive(&mut self, _device: &Device) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn a_stop_waits_for_one_slow_device_and_not_for_all() {
    let leds = SlowLeds::default();
    let outputs = outputs(leds.clone());
    let (service, signals) = Service::new("test", Arc::clone(&outputs));
    let mac = Mac {
        finder: Box::new(FoundOnce(Some(five_devices()))),
        ..rehearsal::mac(Box::<QuietSensors>::default())
    };
    let running = thread::spawn({
        let service = Arc::clone(&service);
        move || {
            let mut runtime = Runtime::new(outputs, mac, StartGrace::FiveMinutes);
            service.act(&mut runtime, &signals, Path::new("/nonexistent"), || Ok(()))
        }
    });
    leds.wait_for_a_write();
    let stopped = Instant::now();
    assert_eq!(
        ask(&service, &json!({"v": 1, "type": "service_stop"}))["ok"],
        true
    );
    assert!(running.join().unwrap().is_ok());
    assert!(stopped.elapsed() < SLOW_WRITE * 2);
    assert_eq!(leds.count(), 1);
}

#[test]
fn commands_of_clients_end_at_a_stop_too() {
    let write =
        |target: &str| json!({"v": 1, "type": "write_led", "program": "off", "target": target});
    let first = &five_devices()[0].target;
    let commands = [
        json!({"v": 1, "type": "output_control", "enabled": false}),
        json!({"v": 1, "type": "play_lid_animation", "kind": "open"}),
        write(first),
    ];
    for command in commands {
        let leds = SlowLeds::default();
        let outputs = outputs(leds.clone());
        outputs.set_devices(five_devices());
        let (service, _signals) = Service::new("test", outputs);
        let clients: Vec<_> = (0..4)
            .map(|_| {
                let (service, command) = (Arc::clone(&service), command.clone());
                thread::spawn(move || ask(&service, &command))
            })
            .collect();
        leds.wait_for_a_write();
        let stopped = Instant::now();
        ask(&service, &json!({"v": 1, "type": "service_stop"}));
        for client in clients {
            client.join().unwrap();
        }
        assert!(stopped.elapsed() < SLOW_WRITE * 2, "{command}");
        assert_eq!(leds.count(), 1, "{command}");
        assert_eq!(
            ask(&service, &write(first))["error"],
            "The service is stopping"
        );
    }
}
