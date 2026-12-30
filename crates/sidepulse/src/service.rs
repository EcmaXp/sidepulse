use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use sidepulse_core::{ProgramState, StatusError, StatusResult};

use crate::clock;
use crate::codex_log;
use crate::endpoint::{account_lock, answering_service, check_observer_socket};
use crate::files::{JournalFile, MarkerFile, SettingsFile, lock_exclusively};
use crate::log::say;
use crate::mac::{self, RealMac};
use crate::outputs::{LedWriter, Outputs, SettingsStore};
use crate::rehearsal::{self, SilentLeds};
use crate::runtime::{Mac, Runtime, StartGrace};
use crate::server::{ProgramServer, refusal};
use crate::settings::{DeviceSetting, Settings};
use crate::user_files::UserFiles;

const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Changed,
    Stop,
}

pub struct Service {
    state: Mutex<ProgramState>,
    outputs: Arc<Outputs>,
    runtime_view: Mutex<Value>,
    signals: Sender<Signal>,
}

impl Service {
    pub fn new(publisher: &str, outputs: Arc<Outputs>) -> (Arc<Self>, Receiver<Signal>) {
        let (signals, received) = channel();
        let service = Self {
            state: Mutex::new(ProgramState::new(publisher)),
            outputs,
            runtime_view: Mutex::new(json!({})),
            signals,
        };
        (Arc::new(service), received)
    }

    pub fn state(&self) -> MutexGuard<'_, ProgramState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn answer(&self, request: &[u8]) -> Value {
        self.reply(request)
            .unwrap_or_else(|error| refusal(&error.to_string()))
    }

    fn reply(&self, request: &[u8]) -> StatusResult<Value> {
        let report: Value =
            serde_json::from_slice(request).map_err(|error| StatusError::new(error.to_string()))?;
        if !report.is_object() {
            return Err(StatusError::new("Report must be an object"));
        }
        match report["type"].as_str() {
            Some("get_state") => self.describe(&report),
            Some(kind) if Outputs::is_command(kind) => {
                let reply = self.outputs.handle(&report, clock::now())?;
                if kind == "service_stop" {
                    self.outputs.stop().request();
                    let _ = self.signals.send(Signal::Stop);
                }
                Ok(reply)
            }
            _ => {
                let ack = self.state().submit(&report, clock::moment())?;
                let _ = self.signals.send(Signal::Changed);
                Ok(ack.to_json())
            }
        }
    }

    fn describe(&self, request: &Value) -> StatusResult<Value> {
        if request["v"].as_u64() != Some(1) {
            return Err(StatusError::new("Unsupported protocol version"));
        }
        let timeout = self.outputs.settings().session_timeout_seconds;
        let (publisher, snapshot) = {
            let state = self.state();
            let snapshot = state.snapshot(Utc::now(), timeout);
            (state.publisher().to_owned(), snapshot)
        };
        let mut reply = json!({
            "ok": true,
            "publisher": publisher,
            "snapshot": snapshot.to_json(),
        });
        if let Value::Object(info) = self.outputs.info() {
            for (key, value) in info {
                reply[key] = value;
            }
        }
        let view = self.runtime_view.lock();
        reply["runtime"] = view.unwrap_or_else(PoisonError::into_inner).clone();
        Ok(reply)
    }

    fn check_waits(&self, codex_home: &Path) {
        let pending = {
            let mut state = self.state();
            state.check_tool_waits(clock::moment().monotonic);
            state.pending_approvals()
        };
        for (approval, is_approved) in codex_log::decisions(codex_home, &pending) {
            let resolved = self
                .state()
                .resolve_approval(&approval, is_approved, clock::moment());
            if let Err(error) = resolved {
                say(&format!("approval was not resolved: {error}"));
            }
        }
    }

    fn tick(&self, runtime: &mut Runtime, codex_home: &Path) {
        self.check_waits(codex_home);
        let timeout = self.outputs.settings().session_timeout_seconds;
        let snapshot = self.state().snapshot(Utc::now(), timeout);
        let ticked = catch_unwind(AssertUnwindSafe(|| runtime.tick(&snapshot, clock::now())));
        if ticked.is_err() {
            say("runtime update failed");
        }
        let mut view = self
            .runtime_view
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *view = runtime.view();
    }

    pub fn act(
        &self,
        runtime: &mut Runtime,
        signals: &Receiver<Signal>,
        codex_home: &Path,
        mut keep_listening: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        loop {
            keep_listening()?;
            let next_tick = Instant::now() + POLL_INTERVAL;
            self.tick(runtime, codex_home);
            loop {
                let left = next_tick.saturating_duration_since(Instant::now());
                match signals.recv_timeout(left) {
                    Ok(Signal::Changed) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                    Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        }
    }

    fn run(&self, signals: &Receiver<Signal>, codex_home: &Path) {
        let mut next_check = Instant::now();
        loop {
            let signal = if self.state().needs_attention() {
                let now = Instant::now();
                if now >= next_check {
                    self.check_waits(codex_home);
                    next_check = now + POLL_INTERVAL;
                }
                signals.recv_timeout(next_check.saturating_duration_since(now))
            } else {
                signals.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match signal {
                Ok(Signal::Changed) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Signal::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

struct NoLeds;

impl LedWriter for NoLeds {
    fn write(&mut self, _program: &str, _target: &str) -> Result<String, String> {
        Err("This service only observes and writes no LED".into())
    }
}

struct FixedSettings(Arc<Settings>);

impl SettingsStore for FixedSettings {
    fn load(&self) -> Arc<Settings> {
        Arc::clone(&self.0)
    }

    fn save_devices(&self, _devices: &[DeviceSetting]) -> Result<(), String> {
        Err("This service only observes and saves no settings".into())
    }
}

pub struct Observation {
    pub socket: PathBuf,
    pub publisher: String,
    pub session_timeout_seconds: f64,
    pub codex_home: PathBuf,
}

fn stop_at_a_signal(service: &Service) -> io::Result<()> {
    let signals = service.signals.clone();
    let stop = service.outputs.stop().clone();
    ctrlc::set_handler(move || {
        stop.request();
        let _ = signals.send(Signal::Stop);
    })
    .map_err(io::Error::other)
}

impl Observation {
    fn outputs(&self, leds: Box<dyn LedWriter>) -> Arc<Outputs> {
        let document = json!({"session_timeout_seconds": self.session_timeout_seconds});
        let settings = Settings::parse(&document, Path::new("/nonexistent"));
        let store = Arc::new(FixedSettings(Arc::new(settings)));
        Arc::new(Outputs::new(leds, store))
    }
}

pub fn observe(options: &Observation) -> io::Result<()> {
    check_observer_socket(&options.socket)?;
    let (service, signals) = Service::new(&options.publisher, options.outputs(Box::new(NoLeds)));
    stop_at_a_signal(&service)?;
    let _server = ProgramServer::start(&options.socket, Arc::clone(&service))?;
    service.run(&signals, &options.codex_home);
    Ok(())
}

fn restarted(
    server: &mut Option<ProgramServer>,
    socket: &Path,
    service: &Arc<Service>,
) -> io::Result<()> {
    if server.as_ref().is_some_and(ProgramServer::is_running) {
        return Ok(());
    }
    *server = None;
    match ProgramServer::start(socket, Arc::clone(service)) {
        Ok(started) => *server = Some(started),
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
        Err(error) => say(&format!("status socket recovery failed: {error}")),
    }
    Ok(())
}

pub fn own_socket_and_act(
    socket: &Path,
    publisher: &str,
    outputs: Arc<Outputs>,
    codex_home: &Path,
    make_mac: impl FnOnce() -> io::Result<Mac>,
) -> io::Result<()> {
    let (service, signals) = Service::new(publisher, Arc::clone(&outputs));
    stop_at_a_signal(&service)?;
    let mut server = Some(ProgramServer::start(socket, Arc::clone(&service))?);
    let mut runtime = Runtime::new(outputs, make_mac()?, StartGrace::FiveMinutes);
    let ended = service.act(&mut runtime, &signals, codex_home, || {
        restarted(&mut server, socket, &service)
    });
    drop(runtime);
    drop(server);
    ended
}

#[cfg(target_os = "macos")]
pub fn rehearse(options: &Observation) -> io::Result<()> {
    check_observer_socket(&options.socket)?;
    let outputs = options.outputs(Box::new(SilentLeds));
    println!("nothing is changed, and no device is searched: --act does both");
    own_socket_and_act(
        &options.socket,
        &options.publisher,
        outputs,
        &options.codex_home,
        || Ok(rehearsal::mac(mac::sensors())),
    )
}

#[cfg(target_os = "macos")]
pub fn act(files: &UserFiles, codex_home: &Path) -> io::Result<()> {
    let _lock = lock_exclusively(&account_lock()?)?;
    if let Some(socket) = answering_service() {
        return Err(io::Error::other(format!(
            "another service answers on {}",
            socket.display()
        )));
    }
    let real = RealMac::new(&files.device_locks());
    let store = Arc::new(SettingsFile::new(files.settings()));
    let outputs = Arc::new(Outputs::new(real.leds(), store));
    let stop = outputs.stop().clone();
    own_socket_and_act(
        &files.socket(),
        &files.publisher()?,
        outputs,
        codex_home,
        || {
            let marker = MarkerFile::open(&files.sleep_marker())?;
            Ok(real.start(marker, JournalFile::new(files.history()), stop))
        },
    )
}
