use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use sidepulse::files::SettingsFile;
use sidepulse::menu::{Action, MenuState, menu_devices};
use sidepulse::opening::{Agent, AgentCommand, ResumeRequest, Resumption};
use sidepulse::settings::LedDisplay;
use sidepulse::user_files::UserFiles;
use sidepulse_core::AwakePolicy;
use sidepulse_status_bar::perform::Context;
use sidepulse_status_bar::watch::Watcher;
use tempfile::TempDir;

const PROGRAM: &str = env!("CARGO_BIN_EXE_sidepulse-status-bar");

struct Home {
    folder: TempDir,
    files: UserFiles,
}

fn variables(home: &Path) -> [(&'static str, PathBuf); 3] {
    [
        ("HOME", home.into()),
        ("XDG_STATE_HOME", home.join("s")),
        ("XDG_CONFIG_HOME", home.join("c")),
    ]
}

impl Home {
    fn new() -> Self {
        let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let known = variables(folder.path());
        let find = |name: &str| {
            let found = known.iter().find(|(known, _)| *known == name);
            found.map(|(_, path)| OsString::from(path))
        };
        let files = UserFiles::find(find).unwrap();
        Self { folder, files }
    }

    #[expect(clippy::disallowed_methods)]
    fn command(&self, name: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(name);
        command
            .env_clear()
            .envs(variables(self.folder.path()))
            .current_dir(self.folder.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn settings(&self) -> Arc<SettingsFile> {
        Arc::new(SettingsFile::new(self.files.settings()))
    }

    fn saved(&self) -> Value {
        serde_json::from_slice(&fs::read(self.files.settings()).unwrap()).unwrap()
    }
}

#[derive(Clone)]
struct Service {
    mode: Arc<Mutex<&'static str>>,
    requests: Arc<Mutex<Vec<Value>>>,
}

fn state(mode: &str) -> Value {
    json!({
        "ok": true,
        "snapshot": {
            "aggregate": {"mode": mode, "active_count": 0, "stale_count": 0},
            "statuses": [],
            "stale_statuses": [],
            "collected_at": "2026-12-30T10:00:00+00:00",
        },
        "devices": [{"device_id": "d1", "model": "Desk", "root": "/nowhere", "target": "t1"}],
        "output_errors": {},
    })
}

impl Service {
    fn start(home: &Home) -> Self {
        let socket = home.files.socket();
        assert!(socket.starts_with(home.folder.path()), "{socket:?}");
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let service = Self {
            mode: Arc::new(Mutex::new("working")),
            requests: Arc::default(),
        };
        let answers = service.clone();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut text = String::new();
                stream.read_to_string(&mut text).unwrap();
                let request = serde_json::from_str(&text).unwrap();
                answers.requests.lock().unwrap().push(request);
                let mode = *answers.mode.lock().unwrap();
                let _ = stream.write_all(state(mode).to_string().as_bytes());
            }
        });
        service
    }

    fn pause(&self) -> MutexGuard<'_, &'static str> {
        self.mode.lock().unwrap()
    }

    fn wait_for(&self, kind: &str) {
        while self.sent(kind).is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn turn(&self, mode: &'static str) {
        *self.mode.lock().unwrap() = mode;
    }

    fn sent(&self, kind: &str) -> Vec<Value> {
        let requests = self.requests.lock().unwrap();
        let wanted = requests.iter().filter(|request| request["type"] == kind);
        wanted.cloned().collect()
    }
}

struct Watching {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Watching {
    fn start(home: &Home) -> Self {
        let mut child = home.command(PROGRAM).arg("watch").spawn().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        Self { child, lines }
    }

    fn message(&self) -> String {
        let line = self.lines.recv_timeout(Duration::from_secs(10)).unwrap();
        let (time, message) = line.split_once(' ').unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(time).is_ok(), "{time}");
        assert_eq!(time.len(), 25);
        message.to_owned()
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_state_is_printed_only_when_it_changes() {
    let home = Home::new();
    let service = Service::start(&home);
    let watching = Watching::start(&home);
    assert_eq!(watching.message(), "state=Working");
    for (mode, message) in [
        ("waiting_for_input", "state=Ask"),
        ("completed", "state=Done"),
        ("idle_ready", "state=Idle"),
    ] {
        service.turn(mode);
        assert_eq!(watching.message(), message);
    }
    assert!(service.sent("write_led").is_empty());
    assert_eq!(home.saved()["devices"][0]["id"], "d1");
}

#[test]
fn a_missing_service_is_told_once() {
    let home = Home::new();
    let watching = Watching::start(&home);
    assert!(watching.message().starts_with("refresh error: "));
    assert_eq!(watching.message(), "state=Ask");
    let silence = watching.lines.recv_timeout(Duration::from_secs(5));
    assert_eq!(silence, Err(mpsc::RecvTimeoutError::Timeout));
    assert!(!home.files.settings().exists());
}

#[test]
fn a_broken_settings_file_is_never_written() {
    let home = Home::new();
    Service::start(&home);
    let path = home.files.settings();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{broken").unwrap();
    let mut watcher = Watcher::new(home.files.clone(), home.settings());
    assert_eq!(watcher.look().state, MenuState::Working);
    assert_eq!(watcher.look(), watcher.look());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
}

#[test]
fn a_file_that_is_being_written_costs_no_device() {
    let home = Home::new();
    let service = Service::start(&home);
    let path = home.files.settings();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = json!({"devices": [{"id": "far", "name": "Far", "brightness": 9, "note": 1}]});
    fs::write(&path, "").unwrap();
    let mut watcher = Watcher::new(home.files.clone(), home.settings());
    let during = service.pause();
    let looking = thread::spawn(move || watcher.look());
    service.wait_for("get_state");
    fs::write(&path, before.to_string()).unwrap();
    drop(during);
    looking.join().unwrap();
    let after = home.saved();
    let ids: Vec<_> = after["devices"].as_array().unwrap().iter().collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(after["devices"][0]["note"], 1);
    assert_eq!(after["devices"][0]["brightness"], 9);
}

#[test]
fn choices_at_the_same_time_all_arrive() {
    let home = Home::new();
    let settings = home.settings();
    let writers: Vec<_> = (0..8)
        .map(|number| {
            let settings = settings.clone();
            thread::spawn(move || {
                for step in 0..20 {
                    let key = format!("{number}-{step}");
                    let change = |document: &mut serde_json::Map<String, Value>| {
                        document.insert(key, json!(step));
                    };
                    settings.change(change).unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    assert_eq!(home.saved().as_object().unwrap().len(), 160);
}

#[test]
fn devices_that_cannot_be_remembered_are_told_once() {
    let home = Home::new();
    Service::start(&home);
    let path = home.files.settings();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "[]").unwrap();
    let watching = Watching::start(&home);
    assert!(watching.message().starts_with("device remember error: "));
    assert_eq!(watching.message(), "state=Working");
    let silence = watching.lines.recv_timeout(Duration::from_secs(5));
    assert_eq!(silence, Err(mpsc::RecvTimeoutError::Timeout));
    fs::write(&path, "{}").unwrap();
    let silence = watching.lines.recv_timeout(Duration::from_secs(5));
    assert_eq!(silence, Err(mpsc::RecvTimeoutError::Timeout));
    assert_eq!(home.saved()["devices"][0]["id"], "d1");
}

#[test]
fn a_choice_changes_its_own_setting_and_no_other() {
    let home = Home::new();
    let service = Service::start(&home);
    let path = home.files.settings();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let before = json!({
        "unknown": [1],
        "devices": [{"id": "d1", "name": "Desk", "extra": 1}, {"id": "d2", "name": "Two"}],
    });
    fs::write(&path, before.to_string()).unwrap();
    let context = Context {
        files: home.files.clone(),
        settings: home.settings(),
        wake: mpsc::channel().0,
    };
    let settings = context.settings.parsed(&before);
    let found = state("working")["devices"].clone();
    let devices = menu_devices(found.as_array().unwrap(), &settings);
    let device = devices.iter().find(|device| device.id == "d1").unwrap();
    let mut dim = device.clone();
    dim.brightness = 7;
    for action in [
        Action::SetBrightness(dim),
        Action::SetDisplay(device.clone(), LedDisplay::Battery),
        Action::SetSleepPolicy(AwakePolicy::Never),
    ] {
        context.carry_out(&action).unwrap();
    }
    assert!(service.sent("write_led").is_empty());
    let manual = Action::SetDisplay(device.clone(), LedDisplay::Custom);
    context.carry_out(&manual).unwrap();
    let writes = service.sent("write_led");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0]["program"], "off");
    assert_eq!(writes[0]["target"], "t1");
    context
        .carry_out(&Action::RemoveDevice("d2".into()))
        .unwrap();
    let after = home.saved();
    assert_eq!(after["unknown"], json!([1]));
    assert_eq!(after["sleep_prevention_policy"], json!(AwakePolicy::Never));
    assert_eq!(after["devices"].as_array().unwrap().len(), 1);
    assert_eq!(after["devices"][0]["brightness"], 7);
    let settings = context.settings.parsed(&after);
    assert_eq!(settings.display_of("d1"), LedDisplay::Custom);
    assert_eq!(after["devices"][0]["extra"], 1);
}

fn saved_session(home: &Home, folder: &Path, session: &str) -> Resumption {
    let command = AgentCommand {
        agent: Agent::Claude,
        session: session.into(),
        folder: folder.into(),
    };
    ResumeRequest::new(command, "A \u{7}title", SystemTime::now())
        .save(&home.files.resume_requests(), Path::new(PROGRAM))
        .unwrap()
}

#[test]
fn a_shell_hands_a_session_over_word_for_word() {
    let home = Home::new();
    let programs = home.folder.path().join("programs");
    fs::create_dir(&programs).unwrap();
    let agent = programs.join("claude");
    let text = "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$PWD\" \"$@\" > \"$HOME/seen\"\n";
    fs::write(&agent, text).unwrap();
    fs::set_permissions(&agent, Permissions::from_mode(0o755)).unwrap();
    let profile = format!("export PATH='{}':/usr/bin:/bin\n", programs.display());
    fs::write(home.folder.path().join(".zprofile"), profile).unwrap();
    let root = home.folder.path().canonicalize().unwrap();
    for nasty in [
        "plain",
        "it's \"quoted\"",
        "$(touch pwned) `touch pwned`",
        "; touch pwned #",
        "two\nlines",
        "-rf",
        "한글 \\ *",
    ] {
        let folder = root.join(nasty);
        fs::create_dir(&folder).unwrap();
        let session = nasty.replace('\n', " ").replacen('-', "x-", 1);
        for by_file in [false, true] {
            let saved = saved_session(&home, &folder, &session);
            let mut command = if by_file {
                home.command(&saved.script)
            } else {
                let mut command = home.command(&saved.line[0]);
                command.args(&saved.line[1..]);
                command
            };
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout.iter().filter(|byte| **byte == 7).count(), 1);
            let seen = fs::read_to_string(root.join("seen")).unwrap();
            let expected = format!("2\n{}\n--resume\n{session}\n", folder.display());
            assert_eq!(seen, expected);
            fs::remove_file(root.join("seen")).unwrap();
        }
    }
    assert!(!root.join("pwned").exists());
    let requests = fs::read_dir(home.files.resume_requests()).unwrap();
    assert_eq!(requests.count(), 0);
}

#[test]
fn a_session_without_its_folder_starts_nothing() {
    let home = Home::new();
    let gone = home.folder.path().join("gone");
    let saved = saved_session(&home, &gone, "one");
    let id = saved.line.last().unwrap();
    for reason in ["the folder of this session is gone", "No such file"] {
        let output = home.command(PROGRAM).args(["resume", id]).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn without_a_known_word_the_program_only_explains_itself() {
    let home = Home::new();
    for words in [vec![], vec!["start"], vec!["resume"], vec!["watch", "now"]] {
        let output = home.command(PROGRAM).args(words).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(home.folder.path()).unwrap().count(), 0);
}
