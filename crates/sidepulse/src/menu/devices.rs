use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

use crate::settings::{DeviceSetting, LedDisplay, Settings};

const NOTCH_ID: &str = "virtual:status-bar";
const PHONE_PREFIX: &str = "ios/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuDevice {
    pub id: String,
    pub name: String,
    pub root: String,
    pub target: Option<String>,
    pub version: Option<String>,
    pub is_connected: bool,
    pub display: LedDisplay,
    pub brightness: u8,
}

fn letters_of(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|letter| letter.is_alphanumeric())
        .collect()
}

fn last_part(root: &str) -> &str {
    let name = Path::new(root).file_name().and_then(|name| name.to_str());
    name.unwrap_or_default()
}

fn is_usb_name(name: &str) -> bool {
    let is_number = |part: &str| part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit());
    name.strip_prefix("Dot-")
        .and_then(|numbers| numbers.split_once('-'))
        .is_some_and(|(bus, address)| is_number(bus) && is_number(address))
}

fn model_of(name: &str) -> String {
    let letters = letters_of(name);
    if is_usb_name(name) || letters.contains("pulsedot") {
        "SidePulse Dot"
    } else if letters.contains("sidepulsepro") {
        "SidePulse Pro"
    } else if name.is_empty() {
        "SidePulse Device"
    } else {
        name
    }
    .to_owned()
}

fn connected(device: &Value, settings: &Settings) -> Option<MenuDevice> {
    let filled = |key: &str| device[key].as_str().filter(|text| !text.is_empty());
    let root = filled("root")?;
    let id = filled("device_id").unwrap_or(root);
    Some(MenuDevice {
        id: id.to_owned(),
        name: filled("model").map_or_else(|| model_of(last_part(root)), str::to_owned),
        root: root.to_owned(),
        target: filled("target").map(str::to_owned),
        version: filled("version").map(str::to_owned),
        is_connected: true,
        display: settings.display_of(id),
        brightness: settings.brightness_of(id),
    })
}

fn remembered(device: &DeviceSetting) -> MenuDevice {
    MenuDevice {
        id: device.id.clone(),
        name: device.name.clone(),
        root: device.path.clone(),
        target: None,
        version: None,
        is_connected: false,
        display: device.display,
        brightness: device.brightness,
    }
}

fn distinct_name(device: &MenuDevice) -> String {
    let root = last_part(&device.root);
    let suffix = if letters_of(root).starts_with(&letters_of(&device.name)) {
        let rest: String = root.chars().skip(device.name.chars().count()).collect();
        rest.trim().to_owned()
    } else {
        root.to_owned()
    };
    if suffix.is_empty() {
        device.name.clone()
    } else {
        format!("{} {suffix}", device.name)
    }
}

pub fn menu_devices(found: &[Value], settings: &Settings) -> Vec<MenuDevice> {
    let mut devices: Vec<MenuDevice> = Vec::new();
    for device in found
        .iter()
        .filter_map(|device| connected(device, settings))
    {
        match devices.iter_mut().find(|known| known.id == device.id) {
            Some(known) => *known = device,
            None => devices.push(device),
        }
    }
    for device in &settings.devices {
        let is_elsewhere = device.id == NOTCH_ID || device.id.starts_with(PHONE_PREFIX);
        if !is_elsewhere && devices.iter().all(|known| known.id != device.id) {
            devices.push(remembered(device));
        }
    }
    devices.sort_by_key(|device| {
        let name = letters_of(&device.name);
        (!device.is_connected, name, device.root.clone())
    });
    let mut counts: HashMap<String, usize> = HashMap::new();
    for device in &devices {
        *counts.entry(device.name.clone()).or_default() += 1;
    }
    for device in &mut devices {
        if counts[&device.name] > 1 {
            device.name = distinct_name(device);
        }
    }
    devices
}

pub fn remembered_devices(
    devices: &[MenuDevice],
    settings: &Settings,
) -> Option<Vec<DeviceSetting>> {
    let mut known = settings.devices.clone();
    for device in devices.iter().filter(|device| device.is_connected) {
        set_device(&mut known, device, |_| {});
    }
    (known != settings.devices).then_some(known)
}

pub fn set_device(
    known: &mut Vec<DeviceSetting>,
    device: &MenuDevice,
    change: impl FnOnce(&mut DeviceSetting),
) {
    let place = known.iter().position(|entry| entry.id == device.id);
    let place = place.unwrap_or_else(|| {
        known.push(DeviceSetting {
            id: device.id.clone(),
            name: String::new(),
            path: String::new(),
            display: device.display,
            brightness: device.brightness,
        });
        known.len() - 1
    });
    let entry = &mut known[place];
    entry.name.clone_from(&device.name);
    entry.path.clone_from(&device.root);
    change(entry);
}
