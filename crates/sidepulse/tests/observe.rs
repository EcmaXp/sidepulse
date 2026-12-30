use std::fs;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use nix::unistd::{User, getuid};
use serde_json::Value;
use sidepulse::endpoint::{fallback_dir, is_live_socket, socket_in};
use tempfile::TempDir;

const LIVE_SOCKET: &str = ".local/state/sidepulse/agent-monitor/program-status.sock";

#[expect(clippy::disallowed_methods)]
fn sidepulse(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sidepulse"));
    command
        .env_clear()
        .env("HOME", home)
        .current_dir(home)
        .stdin(Stdio::null());
    command
}

fn observe(home: &Path, socket: &Path) -> Command {
    let mut command = sidepulse(home);
    command
        .args(["service", "run", "--observe", "--socket"])
        .arg(socket);
    command
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

fn error_of(output: &Output) -> String {
    assert!(!output.status.success());
    String::from_utf8(output.stderr.clone()).unwrap()
}

struct Observer(Child);

impl Drop for Observer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn started(home: &TempDir, socket: &Path) -> Observer {
    let observer = Observer(observe(home.path(), socket).spawn().unwrap());
    let started = Instant::now();
    while UnixStream::connect(socket).is_err() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    observer
}

impl Observer {
    fn ended(&mut self) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the observer does not end");
    }
}

fn ask(socket: &Path, body: &str) -> Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    serde_json::from_slice(&reply).unwrap()
}

#[test]
fn no_socket_is_used_unless_it_is_named() {
    let home = tempfile::tempdir().unwrap();
    let output = sidepulse(home.path())
        .args(["service", "run", "--observe"])
        .output()
        .unwrap();
    assert!(error_of(&output).contains("--socket"));
    assert!(files_in(home.path()).is_empty());
}

#[test]
fn a_service_that_acts_cannot_be_started_yet() {
    let home = tempfile::tempdir().unwrap();
    let output = sidepulse(home.path())
        .args(["service", "run", "--socket", "s.sock"])
        .output()
        .unwrap();
    assert!(error_of(&output).contains("--observe"));
    assert!(files_in(home.path()).is_empty());
}

#[test]
fn the_socket_of_the_real_service_is_refused_under_every_name() {
    let home = tempfile::tempdir().unwrap();
    let live = home.path().join(LIVE_SOCKET);
    let monitor = live.parent().unwrap();
    fs::create_dir_all(monitor).unwrap();
    symlink(monitor, home.path().join("link")).unwrap();
    symlink(&live, home.path().join("socket-link")).unwrap();
    let names = [
        live.clone(),
        PathBuf::from(LIVE_SOCKET),
        monitor.join("../agent-monitor/program-status.sock"),
        monitor.join("../missing/../agent-monitor/program-status.sock"),
        monitor.join("Program-Status.sock"),
        home.path().join(LIVE_SOCKET.to_uppercase()),
        home.path().join("link/program-status.sock"),
        home.path().join("socket-link"),
    ];
    for name in names {
        let output = observe(home.path(), &name).output().unwrap();
        let error = error_of(&output);
        let is_refused = ["belongs to the real service", "without ..", "a link cannot"]
            .iter()
            .any(|reason| error.contains(reason));
        assert!(is_refused, "{}: {error}", name.display());
    }
    assert!(files_in(monitor).is_empty());
    assert_eq!(files_in(monitor.parent().unwrap()).len(), 1);
}

#[test]
fn a_live_socket_is_refused_before_its_folder_exists() {
    let home = tempfile::tempdir().unwrap();
    for name in [LIVE_SOCKET.to_owned(), LIVE_SOCKET.to_uppercase()] {
        let output = observe(home.path(), &home.path().join(name))
            .output()
            .unwrap();
        assert!(error_of(&output).contains("belongs to the real service"));
    }
    assert!(files_in(home.path()).is_empty());
}

#[test]
fn the_live_socket_of_the_account_is_known_without_the_home_variable() {
    let account = User::from_uid(getuid()).unwrap().unwrap();
    assert!(is_live_socket(&account.dir.join(LIVE_SOCKET)));
    assert!(is_live_socket(
        &fallback_dir().join("0123456789abcdef.sock")
    ));
    let real_name = Path::new("/private").join(fallback_dir().strip_prefix("/").unwrap());
    assert!(is_live_socket(&real_name.join("0123456789abcdef.sock")));
    let folder = tempfile::tempdir().unwrap();
    assert!(!is_live_socket(&folder.path().join("program-status.sock")));
    assert!(!is_live_socket(
        &folder.path().join("missing/program-status.sock")
    ));
}

#[test]
fn a_long_state_folder_moves_the_socket_as_in_python() {
    let short = Path::new("/home/user/.local/state/sidepulse/agent-monitor");
    assert_eq!(socket_in(short), short.join("program-status.sock"));
    let long = PathBuf::from("/home").join("x".repeat(90));
    assert_eq!(
        socket_in(&long),
        fallback_dir().join("d7637cd4b406f600.sock")
    );
}

#[test]
fn an_observer_collects_answers_writes_no_led_and_leaves_nothing_behind() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("s.sock");
    let mut observer = started(&home, &socket);

    let report = r#"{"v":1,"type":"program_status","scope":"one","status":{"state":"blocked"}}"#;
    assert_eq!(ask(&socket, report)["ok"], true);
    let state = ask(&socket, r#"{"v":1,"type":"get_state"}"#);
    assert_eq!(state["snapshot"]["aggregate"]["mode"], "waiting_for_input");
    let write = r#"{"v":1,"type":"write_led","program":"off","target":"/nowhere"}"#;
    assert_eq!(
        ask(&socket, write)["error"],
        "No SidePulse device has this target"
    );

    assert_eq!(ask(&socket, r#"{"v":1,"type":"service_stop"}"#)["ok"], true);
    assert!(observer.ended());
    assert!(files_in(home.path()).is_empty());
}

#[expect(clippy::disallowed_methods)]
#[test]
fn a_termination_signal_ends_an_observer_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("s.sock");
    let mut observer = started(&home, &socket);
    let pid = observer.0.id().to_string();
    assert!(
        Command::new("/bin/kill")
            .arg(pid)
            .status()
            .unwrap()
            .success()
    );
    assert!(observer.ended());
    assert!(!socket.exists());
}

#[test]
fn a_tool_that_stays_open_becomes_a_question_while_others_report() {
    let home = tempfile::tempdir().unwrap();
    let socket = home.path().join("s.sock");
    let _observer = started(&home, &socket);
    let report = r#"{"v":1,"type":"program_status","scope":"one","status":{"state":"working"},
        "_tool_wait":{"call":"c","seconds":1,"message":"Is the page open?"}}"#;
    assert_eq!(ask(&socket, report)["ok"], true);
    let mode = || ask(&socket, r#"{"v":1,"type":"get_state"}"#)["snapshot"]["statuses"][0].clone();
    assert_eq!(mode()["mode"], "working");
    let other = r#"{"v":1,"type":"program_status","scope":"two","status":{"state":"idle"}}"#;
    let started = Instant::now();
    while mode()["mode"] != "waiting_for_input" {
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(ask(&socket, other)["ok"], true);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(mode()["message"], "Is the page open?");
}
