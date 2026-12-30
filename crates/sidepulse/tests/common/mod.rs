#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use sidepulse::outputs::{LedWriter, Outputs, SettingsStore};
use sidepulse::settings::{DeviceSetting, Settings};

#[derive(Clone, Default)]
pub struct RecordedLeds(pub Arc<Mutex<Vec<(String, String)>>>);

impl LedWriter for RecordedLeds {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String> {
        let write = (program.to_owned(), target.to_owned());
        self.0.lock().unwrap().push(write);
        Ok(target.to_owned())
    }
}

pub struct DefaultSettings;

impl SettingsStore for DefaultSettings {
    fn load(&self) -> Arc<Settings> {
        Arc::new(Settings::default())
    }

    fn save_devices(&self, _devices: &[DeviceSetting]) -> Result<(), String> {
        Ok(())
    }
}

pub fn outputs(writer: impl LedWriter + 'static) -> Arc<Outputs> {
    Arc::new(Outputs::new(Box::new(writer), Arc::new(DefaultSettings)))
}
