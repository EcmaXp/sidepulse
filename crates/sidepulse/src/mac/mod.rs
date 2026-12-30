mod assertion;
mod events;
mod hardware;
mod launch;
mod opener;
mod processes;
mod programs;
mod registry;
mod sensors;
mod smc;
pub mod switch;
mod terminal;
mod uncached;

pub use opener::{become_agent, launch};
pub use processes::{RunningProcesses, ancestry_of_this_process};
pub use terminal::terminal_columns;

use std::path::Path;
use std::sync::Arc;

use crate::devices::{Finder, Hardware, Leds};
use crate::files::{JournalFile, MarkerFile};
use crate::launch::{Job, LaunchControl};
use crate::log::say;
use crate::outputs::LedWriter;
use crate::runtime::{Mac, Sensors};
use crate::stop::StopFlag;
use crate::user_files::UserFiles;

pub struct RealMac {
    hardware: Arc<dyn Hardware>,
}

impl RealMac {
    pub fn new(device_locks: &Path) -> Self {
        Self {
            hardware: connected_hardware(device_locks),
        }
    }

    pub fn leds(&self) -> Box<dyn LedWriter> {
        Box::new(Leds::new(Arc::clone(&self.hardware)))
    }

    pub fn start(self, marker: MarkerFile, history: JournalFile, stop: StopFlag) -> Mac {
        let take_change: Box<dyn FnMut() -> bool + Send> = match events::watch() {
            Ok(()) => Box::new(events::take_change),
            Err(error) => {
                say(&format!("device notifications unavailable: {error}"));
                Box::new(|| true)
            }
        };
        Mac {
            sensors: sensors(),
            finder: Box::new(Finder::new(self.hardware, take_change, stop)),
            journal: Box::new(history),
            assertion: Box::new(assertion::PowerAssertions::default()),
            sleep: Box::new(switch::SleepSwitch::real()),
            marker: Box::new(marker),
        }
    }
}

pub fn launch_control(job: Job, files: &UserFiles) -> Box<dyn LaunchControl> {
    Box::new(launch::RealLaunchControl::new(job, files))
}

pub fn connected_hardware(device_locks: &Path) -> Arc<dyn Hardware> {
    Arc::new(hardware::ConnectedDevices::new(device_locks))
}

pub fn sensors() -> Box<dyn Sensors> {
    Box::new(sensors::MacSensors::default())
}
