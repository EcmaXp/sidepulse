use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::json;
use sidepulse::client::submit;
use sidepulse::files::SettingsFile;
use sidepulse::launch::{Job, Launcher, Outcome};
use sidepulse::mac::{self, launch_control};
use sidepulse::menu::{Action, MenuDevice, MenuSettings, set_device};
use sidepulse::opening::{Launch, clear_old_requests, open_session};
use sidepulse::settings::{DeviceSetting, LedDisplay};
use sidepulse::user_files::UserFiles;
use sidepulse_core::AgentStatus;

use crate::desk::MacDesk;
use crate::watch::say;

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_HOLD_SECONDS: f64 = 1.5;
const REQUEST_LIFE: Duration = Duration::from_secs(61);

#[derive(Clone)]
pub struct Context {
    pub files: UserFiles,
    pub settings: Arc<SettingsFile>,
    pub wake: Sender<()>,
}

impl Context {
    fn change_device(
        &self,
        device: &MenuDevice,
        change: impl FnOnce(&mut DeviceSetting),
    ) -> Result<(), String> {
        let saved = self.settings.change_devices(|settings| {
            let mut known = settings.devices.clone();
            set_device(&mut known, device, change);
            Some(known)
        });
        saved.map_err(|error| error.to_string())
    }

    fn remove_device(&self, id: &str) -> Result<(), String> {
        let saved = self.settings.change_devices(|settings| {
            let mut known = settings.devices.clone();
            known.retain(|device| device.id != id);
            Some(known)
        });
        saved.map_err(|error| error.to_string())
    }

    fn turn_off(&self, target: &str) -> Result<(), String> {
        let request = json!({
            "v": 1,
            "type": "write_led",
            "program": "off",
            "target": target,
            "hold_seconds": WRITE_HOLD_SECONDS,
        });
        submit(&request, &self.files.sockets(), WRITE_TIMEOUT)
            .map(drop)
            .map_err(|error| error.to_string())
    }

    fn set_display(&self, device: &MenuDevice, display: LedDisplay) -> Result<(), String> {
        self.change_device(device, |entry| entry.display = display)?;
        match &device.target {
            Some(target) if display == LedDisplay::Custom => self.turn_off(target),
            _ => Ok(()),
        }
    }

    fn open(&self, status: &AgentStatus) -> Result<(), String> {
        let document = self.settings.document().unwrap_or_default();
        let settings = MenuSettings::parse(&document, &self.settings.parsed(&document));
        open_session(status, &settings, &MacDesk::new(self.files.clone()))
    }

    fn open_settings(&self) -> Result<(), String> {
        let path = self.files.settings();
        if !path.exists() {
            let created = self.settings.change(|_| {});
            created.map_err(|error| error.to_string())?;
        }
        match mac::launch(&Launch::TextFile(path))? {
            true => Ok(()),
            false => Err("no editor opened the settings file".into()),
        }
    }

    fn service(&self) -> Result<Launcher, String> {
        let user = nix::unistd::getuid().as_raw();
        let control = launch_control(Job::Service, &self.files);
        Launcher::find(control, Job::Service, self.files.home(), user)
            .ok_or_else(|| "No launch agent of the SidePulse service is installed.".into())
    }

    fn start_service(&self) -> Result<(), String> {
        match self.service()?.start()? {
            Outcome::Silent => Err("The service is loaded, but it does not answer.".into()),
            _ => Ok(()),
        }
    }

    fn is_answering(&self) -> bool {
        let request = json!({"v": 1, "type": "get_state"});
        submit(&request, &self.files.sockets(), WRITE_TIMEOUT).is_ok()
    }

    pub fn stop_service(&self) -> Result<(), String> {
        if let Ok(mut service) = self.service() {
            service.stop(false)?;
        }
        if self.is_answering() {
            return Err("The background service is still running.".into());
        }
        Ok(())
    }

    pub fn carry_out(&self, action: &Action) -> Result<(), String> {
        match action {
            Action::OpenSession(status) => self.open(status),
            Action::SetDisplay(device, display) => self.set_display(device, *display),
            Action::SetBrightness(device) => {
                self.change_device(device, |entry| entry.brightness = device.brightness)
            }
            Action::RemoveDevice(id) => self.remove_device(id),
            Action::SetSleepPolicy(policy) => self
                .settings
                .change(|document| {
                    document.insert("sleep_prevention_policy".into(), json!(policy));
                })
                .map_err(|error| error.to_string()),
            Action::StartService => self.start_service(),
            Action::OpenSettings => self.open_settings(),
            Action::Quit => Ok(()),
        }
    }

    pub fn perform(&self, action: Action) {
        let context = self.clone();
        thread::spawn(move || {
            if let Err(error) = context.carry_out(&action) {
                say(&format!("menu error: {error}"));
            }
            let _ = context.wake.send(());
            if matches!(action, Action::OpenSession(_)) {
                thread::sleep(REQUEST_LIFE);
                clear_old_requests(&context.files.resume_requests(), SystemTime::now());
            }
        });
    }
}
