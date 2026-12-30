use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::awake::{AwakeAssertion, ChangeError, Marker, SleepSetting};
use crate::outputs::{Device, LedWriter};
use crate::runtime::{DeviceFinder, Journal, Mac, Sensors};

fn say(action: &str) {
    println!("would {action}");
}

pub struct SilentLeds;

impl LedWriter for SilentLeds {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String> {
        say(&format!("write {program:?} to {target}"));
        Ok(target.to_owned())
    }
}

struct NoDevices;

impl DeviceFinder for NoDevices {
    fn changed_devices(&mut self) -> Option<Result<Vec<Device>, String>> {
        None
    }

    fn keep_alive(&mut self, _device: &Device) -> Result<(), String> {
        Ok(())
    }
}

struct PrintedJournal;

impl Journal for PrintedJournal {
    fn record(&mut self, _row: &Value) -> Result<(), String> {
        Ok(())
    }

    fn log(&mut self, line: &str) {
        println!("{line}");
    }
}

#[derive(Default)]
struct PrintedAssertion {
    is_held: bool,
}

impl AwakeAssertion for PrintedAssertion {
    fn hold(&mut self) -> Result<(), String> {
        say("hold power assertions");
        self.is_held = true;
        Ok(())
    }

    fn release(&mut self) {
        say("release the power assertions");
        self.is_held = false;
    }

    fn is_held(&mut self) -> bool {
        self.is_held
    }
}

struct PrintedSleep {
    started: Instant,
    is_disabled: Option<bool>,
}

impl SleepSetting for PrintedSleep {
    fn is_helper_installed(&mut self) -> bool {
        true
    }

    fn is_disabled(&mut self) -> Option<bool> {
        self.is_disabled
    }

    fn set_disabled(&mut self, is_disabled: bool) -> Result<(), ChangeError> {
        say(&format!("set disablesleep to {}", u8::from(is_disabled)));
        self.is_disabled = Some(is_disabled);
        Ok(())
    }

    fn is_change_running(&mut self) -> bool {
        false
    }

    fn sleep_display(&mut self) -> Result<(), String> {
        say("put the display to sleep");
        Ok(())
    }

    fn elapsed(&mut self) -> Duration {
        self.started.elapsed()
    }

    fn wait(&mut self, time: Duration) {
        thread::sleep(time);
    }
}

#[derive(Default)]
struct RememberedMarker {
    is_set: bool,
}

impl Marker for RememberedMarker {
    fn is_set(&mut self) -> bool {
        self.is_set
    }

    fn set(&mut self) -> Result<(), String> {
        self.is_set = true;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.is_set = false;
        Ok(())
    }
}

pub fn mac(mut sensors: Box<dyn Sensors>) -> Mac {
    let is_disabled = sensors.sleep().state.sleep_disabled;
    Mac {
        sensors,
        finder: Box::new(NoDevices),
        journal: Box::new(PrintedJournal),
        assertion: Box::new(PrintedAssertion::default()),
        sleep: Box::new(PrintedSleep {
            started: Instant::now(),
            is_disabled,
        }),
        marker: Box::new(RememberedMarker::default()),
    }
}
