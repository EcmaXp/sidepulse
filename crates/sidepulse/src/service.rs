use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use sidepulse_core::{ProgramState, StatusError, StatusResult};

use crate::clock;
use crate::codex_log;
use crate::commands::{LedWriter, NoLeds, OutputCommands};
use crate::endpoint::check_observer_socket;
use crate::server::{ProgramServer, refusal};

const POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Changed,
    Stop,
}

pub struct Service {
    state: Mutex<ProgramState>,
    commands: OutputCommands,
    session_timeout_seconds: f64,
    signals: Sender<Signal>,
}

impl Service {
    pub fn new(
        publisher: &str,
        session_timeout_seconds: f64,
        writer: impl LedWriter + 'static,
    ) -> (Arc<Self>, Receiver<Signal>) {
        let (signals, received) = channel();
        let service = Self {
            state: Mutex::new(ProgramState::new(publisher)),
            commands: OutputCommands::new(writer),
            session_timeout_seconds,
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
            Some(kind) if OutputCommands::is_command(kind) => {
                let reply = self.commands.handle(&report)?;
                if kind == "service_stop" {
                    let _ = self.signals.send(Signal::Stop);
                }
                Ok(reply)
            }
            _ => {
                let ack = self.state().submit(&report, clock::now())?;
                let _ = self.signals.send(Signal::Changed);
                Ok(ack.to_json())
            }
        }
    }

    fn describe(&self, request: &Value) -> StatusResult<Value> {
        if request["v"].as_u64() != Some(1) {
            return Err(StatusError::new("Unsupported protocol version"));
        }
        let (publisher, snapshot) = {
            let state = self.state();
            let snapshot = state.snapshot(Utc::now(), self.session_timeout_seconds);
            (state.publisher().to_owned(), snapshot)
        };
        let mut reply = json!({
            "ok": true,
            "publisher": publisher,
            "snapshot": snapshot.to_json(),
        });
        for (key, value) in self.commands.info() {
            reply[key] = value;
        }
        Ok(reply)
    }

    fn check_waits(&self, codex_home: &Path) {
        let pending = {
            let mut state = self.state();
            state.check_tool_waits(clock::now().monotonic);
            state.pending_approvals()
        };
        for (approval, is_approved) in codex_log::decisions(codex_home, &pending) {
            let resolved = self
                .state()
                .resolve_approval(&approval, is_approved, clock::now());
            if let Err(error) = resolved {
                eprintln!("sidepulse service: approval was not resolved: {error}");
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

pub struct Observation {
    pub socket: PathBuf,
    pub publisher: String,
    pub session_timeout_seconds: f64,
    pub codex_home: PathBuf,
}

pub fn observe(options: &Observation) -> io::Result<()> {
    check_observer_socket(&options.socket)?;
    let (service, signals) =
        Service::new(&options.publisher, options.session_timeout_seconds, NoLeds);
    let stop = service.signals.clone();
    ctrlc::set_handler(move || {
        let _ = stop.send(Signal::Stop);
    })
    .map_err(io::Error::other)?;
    let _server = ProgramServer::start(&options.socket, Arc::clone(&service))?;
    service.run(&signals, &options.codex_home);
    Ok(())
}
