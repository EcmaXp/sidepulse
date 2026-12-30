use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use chrono::Local;
use serde_json::{Map, Value, json};
use sidepulse::client::submit;
use sidepulse::files::SettingsFile;
use sidepulse::menu::{
    Entry, MenuDevice, MenuInput, MenuSettings, MenuState, StateLog, log_line, menu, menu_devices,
    menu_without_service, remembered_devices,
};
use sidepulse::settings::Settings;
use sidepulse::user_files::UserFiles;
use sidepulse_core::MonitorSnapshot;

const INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub state: MenuState,
    pub has_failed_output: bool,
    pub shows_icon: bool,
    pub entries: Vec<Entry>,
}

pub fn say(message: &str) {
    let message = message.replace(char::is_control, " ");
    let mut output = io::stdout();
    let _ = writeln!(output, "{}", log_line(&Local::now(), &message));
    let _ = output.flush();
}

pub struct Watcher {
    files: UserFiles,
    settings: Arc<SettingsFile>,
    document: Value,
    log: StateLog,
    last_error: Option<String>,
    not_remembered: Option<(Value, Vec<MenuDevice>)>,
}

impl Watcher {
    pub fn new(files: UserFiles, settings: Arc<SettingsFile>) -> Self {
        Self {
            files,
            settings,
            document: Value::Null,
            log: StateLog::default(),
            last_error: None,
            not_remembered: None,
        }
    }

    fn remember(&mut self, devices: &[MenuDevice], settings: &Settings) {
        if remembered_devices(devices, settings).is_none() {
            return;
        }
        let attempt = (self.document.clone(), devices.to_vec());
        if self.not_remembered.as_ref() == Some(&attempt) {
            return;
        }
        let saved = self
            .settings
            .change_devices(|settings| remembered_devices(devices, settings));
        if let Err(error) = saved {
            say(&format!("device remember error: {error}"));
            self.not_remembered = Some(attempt);
        }
    }

    fn view(&mut self, menu_settings: &MenuSettings, settings: &Settings) -> Result<View, String> {
        let request = json!({"v": 1, "type": "get_state"});
        let mut reply =
            submit(&request, &self.files.sockets(), TIMEOUT).map_err(|error| error.to_string())?;
        let snapshot: MonitorSnapshot = serde_json::from_value(reply["snapshot"].take())
            .map_err(|_| "Invalid daemon response".to_owned())?;
        let found = reply["devices"].as_array().map(Vec::as_slice);
        let found = found.unwrap_or_default();
        let devices = menu_devices(found, settings);
        self.remember(&devices, settings);
        let no_errors = Map::new();
        let errors = reply["output_errors"].as_object().unwrap_or(&no_errors);
        let entries = menu(&MenuInput {
            snapshot: &snapshot,
            settings,
            menu_settings,
            devices: &devices,
            errors,
        });
        Ok(View {
            state: MenuState::of(snapshot.aggregate.mode),
            has_failed_output: !errors.is_empty(),
            shows_icon: menu_settings.shows_icon,
            entries,
        })
    }

    pub fn look(&mut self) -> View {
        if let Some(document) = self.settings.document() {
            self.document = document;
        }
        let settings = self.settings.parsed(&self.document);
        let menu_settings = MenuSettings::parse(&self.document, &settings);
        let view = self.view(&menu_settings, &settings);
        let error = view.as_ref().err().cloned();
        if error != self.last_error {
            if let Some(error) = &error {
                say(&format!("refresh error: {error}"));
            }
            self.last_error = error;
        }
        let view = view.unwrap_or_else(|error| View {
            state: MenuState::Ask,
            has_failed_output: false,
            shows_icon: menu_settings.shows_icon,
            entries: menu_without_service(&error),
        });
        if let Some(change) = self.log.change_to(view.state) {
            say(&change);
        }
        view
    }

    pub fn run(mut self, mut shown: Option<View>, wake: &Receiver<()>, mut show: impl FnMut(View)) {
        loop {
            let view = self.look();
            if shown.as_ref() != Some(&view) {
                shown = Some(view.clone());
                show(view);
            }
            if wake.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Disconnected) {
                return;
            }
            while wake.try_recv().is_ok() {}
        }
    }
}
