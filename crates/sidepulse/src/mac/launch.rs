use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use super::programs;
use super::sensors;
use crate::client::submit;
use crate::launch::{LaunchControl, LaunchRequest};

const LAUNCHCTL: &str = "/bin/launchctl";
const INTERVAL: Duration = Duration::from_millis(50);
const LIMIT: Duration = Duration::from_secs(60);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct RealLaunchControl {
    started: Instant,
    sockets: Vec<PathBuf>,
}

impl RealLaunchControl {
    pub(super) fn new(sockets: Vec<PathBuf>) -> Self {
        Self {
            started: Instant::now(),
            sockets,
        }
    }
}

impl LaunchControl for RealLaunchControl {
    fn run(&mut self, request: &LaunchRequest) -> Result<i32, String> {
        let line = [vec![LAUNCHCTL.into()], request.arguments()].concat();
        let mut program = programs::start_beyond_ctrl_c(&line)?;
        let deadline = Instant::now() + LIMIT;
        while Instant::now() < deadline {
            if let Some(status) = program.status() {
                return status?.code().ok_or_else(|| "launchctl was ended".into());
            }
            thread::sleep(INTERVAL);
        }
        Err("launchctl did not end in time".into())
    }

    fn is_answering(&mut self) -> bool {
        let request = json!({"v": 1, "type": "get_state"});
        submit(&request, &self.sockets, ANSWER_TIMEOUT).is_ok()
    }

    fn is_file(&mut self, path: &Path) -> bool {
        path.is_file()
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        sensors().is_lid_closed()
    }

    fn elapsed(&mut self) -> Duration {
        self.started.elapsed()
    }

    fn wait(&mut self, time: Duration) {
        thread::sleep(time);
    }
}
