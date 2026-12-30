#![allow(dead_code)]

pub mod desk;
pub mod home;

use std::sync::{Arc, Mutex};

use sidepulse::outputs::{Device, LedWriter, Outputs, SettingsStore};
use sidepulse::runtime::{Sensors, SleepReading, Temperatures};
use sidepulse::settings::{DeviceSetting, Settings};
use sidepulse_core::MacSleepSnapshot;
use sidepulse_device::battery_diagnostics::BatterySnapshot;

#[derive(Clone, Default)]
pub struct RecordedLeds(pub Arc<Mutex<Vec<(String, String)>>>);

impl LedWriter for RecordedLeds {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String> {
        let write = (program.to_owned(), target.to_owned());
        self.0.lock().unwrap().push(write);
        Ok(target.to_owned())
    }
}

#[derive(Default)]
pub struct QuietSensors {
    pub is_sleep_disabled: Option<bool>,
    pub battery: BatterySnapshot,
    pub has_external_display: bool,
}

impl Sensors for QuietSensors {
    fn battery(&mut self, _full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String> {
        Ok(self.battery.clone())
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        Ok(Some(false))
    }

    fn is_external_display_active(&mut self) -> Option<bool> {
        Some(self.has_external_display)
    }

    fn sleep(&mut self) -> SleepReading {
        SleepReading {
            state: MacSleepSnapshot {
                sleep_disabled: self.is_sleep_disabled,
                ..MacSleepSnapshot::default()
            },
            error: None,
        }
    }

    fn temperatures(&mut self) -> Temperatures {
        Temperatures::default()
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
