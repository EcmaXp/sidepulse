#![allow(dead_code)]

pub mod desk;
pub mod home;

use std::sync::{Arc, Mutex};

use sidepulse::outputs::{Device, LedWriter, Outputs, SettingsStore};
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

pub const DOT_TARGET: &str = "/dev/sidepulse-usb/Dot-001-002";

pub fn dot() -> Device {
    Device {
        root: DOT_TARGET.into(),
        target: DOT_TARGET.into(),
        reason: "USB control".into(),
        device_id: Some("sidepulse:DOT-1".into()),
        model: "SidePulse Dot".into(),
        version: "1.1.17".into(),
        serial: "DOT-1".into(),
        connection: "USB".into(),
        led_count: Some(2),
    }
}

pub fn outputs(writer: impl LedWriter + 'static) -> Arc<Outputs> {
    let outputs = Outputs::new(Box::new(writer), Arc::new(DefaultSettings));
    outputs.set_devices(vec![dot()]);
    Arc::new(outputs)
}
