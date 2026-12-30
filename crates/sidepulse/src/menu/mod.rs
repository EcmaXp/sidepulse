mod devices;
mod sessions;
mod settings;
mod state;

pub use devices::{MenuDevice, menu_devices, remembered_devices, set_device};
pub use sessions::{
    SessionRow, is_live_in_herdr, is_remote, is_t3_origin, normalized_origin, title_and_project,
};
pub use settings::{MenuSettings, OpenAction, TerminalApp};
pub use state::{MenuState, Motion, StateLog, log_line};

use serde_json::{Map, Value};
use sidepulse_core::{AgentStatus, AwakePolicy, MonitorSnapshot};

use crate::settings::{LedDisplay, Settings};
use sessions::session_rows;

const DISPLAYS: [(&str, LedDisplay); 3] = [
    ("Agent Status", LedDisplay::Agent),
    ("Battery Level", LedDisplay::Battery),
    ("Manual", LedDisplay::Custom),
];
const POLICIES: [(&str, AwakePolicy); 3] = [
    ("Never", AwakePolicy::Never),
    ("When Agents Work", AwakePolicy::Agents),
    ("Always", AwakePolicy::Always),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    OpenSession(Box<AgentStatus>),
    SetDisplay(MenuDevice, LedDisplay),
    SetBrightness(MenuDevice),
    RemoveDevice(String),
    SetSleepPolicy(AwakePolicy),
    StartService,
    OpenSettings,
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub title: String,
    pub action: Option<Action>,
    pub is_on: bool,
    pub tooltip: Option<String>,
    pub key: &'static str,
    pub children: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Separator,
    Item(Item),
    Slider(MenuDevice),
}

fn text(title: impl Into<String>) -> Entry {
    Entry::Item(Item {
        title: title.into(),
        ..Item::default()
    })
}

fn button(title: &str, action: Action, is_on: bool) -> Entry {
    Entry::Item(Item {
        title: title.into(),
        action: Some(action),
        is_on,
        ..Item::default()
    })
}

fn button_with_key(title: &str, action: Action, key: &'static str) -> Entry {
    Entry::Item(Item {
        title: title.into(),
        action: Some(action),
        key,
        ..Item::default()
    })
}

fn heading() -> Entry {
    text(concat!("SidePulse  Rust ", env!("CARGO_PKG_VERSION")))
}

fn session_entry(row: SessionRow) -> Entry {
    let is_local = !is_remote(&row.status);
    Entry::Item(Item {
        title: row.title,
        tooltip: row.tooltip,
        action: Some(Action::OpenSession(Box::new(row.status))).filter(|_| is_local),
        ..Item::default()
    })
}

fn failure_entries(error: &str) -> Vec<Entry> {
    let mut warning = Item {
        title: "LED update failed".into(),
        ..Item::default()
    };
    warning.tooltip = Some(error.into());
    vec![Entry::Item(warning), text(error), Entry::Separator]
}

fn brightness_percent(brightness: u8) -> u64 {
    (f64::from(brightness) / 255.0 * 100.0).round_ties_even() as u64
}

fn device_entry(device: &MenuDevice, error: Option<&str>) -> Entry {
    let mut children = error.map(failure_entries).unwrap_or_default();
    children.extend(DISPLAYS.map(|(title, display)| {
        let action = Action::SetDisplay(device.clone(), display);
        button(title, action, device.display == display)
    }));
    children.push(Entry::Separator);
    if device.is_connected {
        let version = device.version.as_deref().unwrap_or("unavailable");
        children.extend([text(format!("Firmware {version}")), Entry::Separator]);
    }
    let percent = brightness_percent(device.brightness);
    children.push(text(format!("Brightness {percent}%")));
    children.push(Entry::Slider(device.clone()));
    if !device.is_connected {
        let remove = Action::RemoveDevice(device.id.clone());
        children.extend([
            Entry::Separator,
            text("Not connected"),
            button("Remove", remove, false),
        ]);
    }
    let warning = if error.is_some() { "\u{26a0} " } else { "" };
    Entry::Item(Item {
        title: format!("{warning}{}", device.name),
        is_on: device.is_connected,
        tooltip: error.map(str::to_owned),
        children,
        ..Item::default()
    })
}

fn end_entries() -> [Entry; 2] {
    [
        button_with_key("Settings...", Action::OpenSettings, ","),
        button_with_key("Quit", Action::Quit, "q"),
    ]
}

pub struct MenuInput<'a> {
    pub snapshot: &'a MonitorSnapshot,
    pub settings: &'a Settings,
    pub menu_settings: &'a MenuSettings,
    pub devices: &'a [MenuDevice],
    pub errors: &'a Map<String, Value>,
}

pub fn menu(input: &MenuInput) -> Vec<Entry> {
    let rows = |are_remote| session_rows(input.snapshot, input.menu_settings, are_remote);
    let mut entries = vec![heading(), Entry::Separator, text("Agents")];
    let local = rows(false);
    if local.is_empty() {
        entries.push(text("No recent sessions"));
    }
    entries.extend(local.into_iter().map(session_entry));
    let remote = rows(true);
    if !remote.is_empty() {
        entries.push(text("Remote Herdr"));
        entries.extend(remote.into_iter().map(session_entry));
    }
    let error_of = |device: &MenuDevice| {
        let error = input.errors.get(&device.id).and_then(Value::as_str);
        error.filter(|error| device.is_connected && !error.is_empty())
    };
    let has_failed = input
        .devices
        .iter()
        .any(|device| error_of(device).is_some());
    entries.push(Entry::Separator);
    entries.push(text(if has_failed {
        "Devices \u{2014} LED output failed"
    } else {
        "Devices"
    }));
    if input.devices.is_empty() {
        entries.push(text("No devices"));
    }
    let devices = input.devices.iter();
    entries.extend(devices.map(|device| device_entry(device, error_of(device))));
    entries.extend([Entry::Separator, text("Closed-Lid Sleep Prevention")]);
    entries.extend(POLICIES.map(|(title, policy)| {
        let is_on = input.settings.sleep_policy == policy;
        button(title, Action::SetSleepPolicy(policy), is_on)
    }));
    entries.push(Entry::Separator);
    entries.extend(end_entries());
    entries
}

pub fn menu_without_service(error: &str) -> Vec<Entry> {
    let mut entries = vec![
        heading(),
        Entry::Separator,
        text(format!("Service unavailable: {error}")),
        Entry::Separator,
        button("Start Background Service", Action::StartService, false),
    ];
    entries.extend(end_entries());
    entries
}
