mod common;

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sidepulse::outputs::LedWriter;
use sidepulse::server::ProgramServer;
use sidepulse::service::{Service, Signal};
use tempfile::TempDir;

use common::{DOT_TARGET, RecordedLeds, outputs};

struct Running {
    server: Option<ProgramServer>,
    service: Arc<Service>,
    signals: Receiver<Signal>,
    leds: RecordedLeds,
    socket: PathBuf,
    _folder: TempDir,
}

fn running() -> Running {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("private/s.sock");
    let leds = RecordedLeds::default();
    let (service, signals) = Service::new("observer-1", outputs(leds.clone()));
    let server = ProgramServer::start(&socket, Arc::clone(&service)).unwrap();
    Running {
        server: Some(server),
        service,
        signals,
        leds,
        socket,
        _folder: folder,
    }
}

fn connect(socket: &Path) -> UnixStream {
    let stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn reply(mut stream: UnixStream) -> Value {
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    serde_json::from_slice(&reply).unwrap()
}

fn ask(socket: &Path, body: &[u8]) -> Value {
    let mut stream = connect(socket);
    let _ = stream.write_all(body);
    let _ = stream.shutdown(Shutdown::Write);
    reply(stream)
}

fn report(scope: &str) -> Vec<u8> {
    json!({"v": 1, "type": "program_status", "scope": scope, "status": {"state": "working"}})
        .to_string()
        .into_bytes()
}

fn without_times(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for key in ["updated_at", "age_seconds", "collected_at"] {
                fields.remove(key);
            }
            fields.values_mut().for_each(without_times);
        }
        Value::Array(items) => items.iter_mut().for_each(without_times),
        _ => {}
    }
}

fn is_parser_error(answer: &Value) -> bool {
    let error = answer["error"].as_str().unwrap_or_default();
    ["char ", "codec can't decode"]
        .iter()
        .any(|part| error.contains(part))
}

#[test]
fn the_clients_of_this_socket_get_the_answers_of_python() {
    let running = running();
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../resources/parity/python-socket-answers.json"
    ))
    .unwrap();
    assert!(cases.len() > 20);
    for case in cases {
        let body: Vec<u8> = case["body"]
            .as_str()
            .unwrap()
            .chars()
            .map(|ch| u8::try_from(u32::from(ch)).unwrap())
            .collect();
        let mut answer = ask(&running.socket, &body);
        without_times(&mut answer);
        if is_parser_error(&case["answer"]) {
            assert_eq!(answer["ok"], false, "{}", case["name"]);
            assert!(answer["error"].is_string(), "{}", case["name"]);
            continue;
        }
        for key in ["output_errors", "outputs_enabled", "devices", "runtime"] {
            if answer.get("snapshot").is_some() {
                assert!(answer.as_object_mut().unwrap().remove(key).is_some());
            }
        }
        assert_eq!(answer, case["answer"], "{}", case["name"]);
    }
    let writes = running.leds.0.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1, DOT_TARGET);
}

#[test]
fn two_clients_at_once_are_both_counted() {
    let running = running();
    let clients: Vec<_> = (0..2)
        .map(|client| {
            let socket = running.socket.clone();
            thread::spawn(move || {
                (0..200)
                    .filter(|_| ask(&socket, &report(&format!("client-{client}")))["ok"] == true)
                    .count()
            })
        })
        .collect();
    for client in clients {
        assert_eq!(client.join().unwrap(), 200);
    }
    let state = ask(&running.socket, br#"{"v":1,"type":"get_state"}"#);
    assert_eq!(state["snapshot"]["aggregate"]["active_count"], 2);
    let last = ask(&running.socket, &report("client-0"));
    assert_eq!(
        (&last["seq"], &last["revision"]),
        (&json!(201), &json!(401))
    );
}

#[test]
fn a_silent_client_is_dropped_and_does_not_hold_up_the_others() {
    let running = running();
    let silent = connect(&running.socket);
    assert_eq!(ask(&running.socket, &report("quick"))["ok"], true);
    let started = Instant::now();
    assert_eq!(reply(silent), json!({"ok": false, "error": "timed out"}));
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn a_client_that_trickles_is_cut_off_at_the_deadline() {
    let running = running();
    let mut slow = connect(&running.socket);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1300) {
        if slow.write_all(b" ").is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        reply(slow),
        json!({"ok": false, "error": "Report deadline exceeded"})
    );
}

#[test]
fn a_fifth_client_hears_that_the_service_is_busy() {
    let running = running();
    let is_busy = (0..5).any(|_| {
        let _silent: Vec<_> = (0..4).map(|_| connect(&running.socket)).collect();
        thread::sleep(Duration::from_millis(50));
        reply(connect(&running.socket))
            == json!({"ok": false, "error": "Daemon is busy; retry shortly"})
    });
    assert!(is_busy);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(&running.socket, &report("later"))["ok"], true);
}

#[test]
fn a_slow_led_does_not_hold_up_a_question_about_the_state() {
    struct SlowLeds;
    impl LedWriter for SlowLeds {
        fn write(&mut self, _program: &str, target: &str) -> Result<String, String> {
            thread::sleep(Duration::from_secs(2));
            Ok(target.to_owned())
        }
    }
    let (service, _signals) = Service::new("observer-1", outputs(SlowLeds));
    thread::scope(|scope| {
        let write = br#"{"v":1,"type":"write_led","program":"off","target":"/dev/sidepulse-usb/Dot-001-002"}"#;
        let slow = scope.spawn(|| service.answer(write));
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        assert_eq!(service.answer(br#"{"v":1,"type":"get_state"}"#)["ok"], true);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(slow.join().unwrap()["ok"], true);
    });
}

#[test]
fn a_client_that_leaves_without_reading_harms_nobody() {
    let running = running();
    for _ in 0..20 {
        let mut stream = connect(&running.socket);
        let _ = stream.write_all(&report("gone"));
        drop(stream);
    }
    thread::sleep(Duration::from_millis(100));
    assert_eq!(ask(&running.socket, &report("stays"))["ok"], true);
    assert!(running.server.as_ref().unwrap().is_running());
}

#[test]
fn only_the_owner_may_use_the_socket() {
    let running = running();
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&running.socket), 0o600);
    assert_eq!(mode(running.socket.parent().unwrap()), 0o700);
}

#[test]
fn a_second_service_leaves_the_first_one_alone() {
    let running = running();
    let second = ProgramServer::start(&running.socket, Arc::clone(&running.service));
    assert_eq!(
        second.err().unwrap().to_string(),
        "Program status service already running"
    );
    assert_eq!(ask(&running.socket, &report("first"))["ok"], true);
}

#[test]
fn an_abandoned_socket_is_replaced_and_a_file_is_not() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("s.sock");
    drop(UnixListener::bind(&socket).unwrap());
    let (service, _signals) = Service::new("observer-1", outputs(RecordedLeds::default()));
    let server = ProgramServer::start(&socket, Arc::clone(&service)).unwrap();
    assert_eq!(ask(&socket, &report("new"))["ok"], true);
    drop(server);
    assert!(!socket.exists());

    std::fs::write(&socket, "a file").unwrap();
    assert!(ProgramServer::start(&socket, service).is_err());
    assert_eq!(std::fs::read_to_string(&socket).unwrap(), "a file");
}

#[test]
fn a_stopped_server_keeps_the_socket_of_its_successor() {
    let mut running = running();
    std::fs::remove_file(&running.socket).unwrap();
    let successor = UnixListener::bind(&running.socket).unwrap();
    drop(running.server.take());
    assert!(running.socket.exists());
    drop(successor);
}

#[test]
fn a_stop_command_is_answered_and_passed_on() {
    let running = running();
    let answer = ask(&running.socket, br#"{"v":1,"type":"service_stop"}"#);
    assert_eq!(answer, json!({"ok": true}));
    assert_eq!(running.signals.try_recv(), Ok(Signal::Stop));
}

#[test]
fn a_program_is_written_only_to_a_device_that_was_found() {
    let running = running();
    for target in [
        "/Volumes/Backup",
        "/tmp",
        "../LEDS.LED",
        "/dev/sidepulse-usb/Dot-009-009",
    ] {
        let write = json!({"v": 1, "type": "write_led", "program": "off", "target": target});
        let answer = ask(&running.socket, write.to_string().as_bytes());
        assert_eq!(answer["error"], "No SidePulse device has this target");
    }
    assert!(running.leds.0.lock().unwrap().is_empty());
}
