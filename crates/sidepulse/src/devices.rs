use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sidepulse_device::read2me::{self, ControlFile};
use sidepulse_device::status_file::{MAX_STATUS_BYTES, Model, STATUS_FILE_NAME, StatusFile};
use sidepulse_device::transport::{Clock, WriteError};
use sidepulse_device::usb::{self, ControlPipe, DotAddress, DotInfo, TransferError};
use sidepulse_device::{DEFAULT_FILE_NAME, is_device_name, normalize_led_text, validate_led_text};

use crate::outputs::{Device, LedWriter};
use crate::runtime::DeviceFinder;
use crate::stop::StopFlag;

const KEEPALIVE_BYTES: usize = 512;
const HIDDEN_VOLUMES: [&str; 2] = [".timemachine", "Macintosh HD"];

#[derive(Debug)]
pub enum FileError {
    Denied,
    Failed(io::Error),
}

pub trait Hardware: Send + Sync {
    fn volumes(&self) -> Vec<PathBuf>;
    fn exists(&self, path: &Path) -> bool;
    fn read_uncached(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>>;
    fn write_file(&self, target: &Path, program: &str) -> Result<(), FileError>;
    fn open_control_file(&self, volume: &Path) -> io::Result<Box<dyn ControlFile>>;
    fn dots(&self) -> Vec<DotAddress>;
    fn open_dot(&self, address: DotAddress) -> Result<Box<dyn ControlPipe>, TransferError>;
    fn dot_of_volume(&self, volume: &Path) -> Option<DotAddress>;
    fn lock(&self, root: &Path) -> io::Result<Box<dyn Any>>;
    fn clock(&self) -> Box<dyn Clock>;
    fn random(&self) -> u32;
}

fn read_status_file(hardware: &dyn Hardware, volume: &Path) -> StatusFile {
    let data = hardware.read_uncached(&volume.join(STATUS_FILE_NAME), MAX_STATUS_BYTES);
    StatusFile::parse(&data.unwrap_or_default())
}

fn mounted_device(hardware: &dyn Hardware, volume: &Path) -> Option<Device> {
    let name = volume.file_name()?.to_string_lossy();
    if HIDDEN_VOLUMES.contains(&name.as_ref()) {
        return None;
    }
    let target = volume.join(DEFAULT_FILE_NAME);
    let has_files = hardware.exists(&target) || hardware.exists(&volume.join(STATUS_FILE_NAME));
    let reason = if has_files {
        "contains LEDS.LED"
    } else if is_device_name(&name) {
        "name matches device"
    } else {
        return None;
    };
    let status = read_status_file(hardware, volume);
    let model = status.model(&name);
    let serial = status.serial();
    Some(Device {
        root: volume.to_string_lossy().into_owned(),
        target: target.to_string_lossy().into_owned(),
        reason: reason.into(),
        device_id: (serial != "unassigned").then(|| format!("sidepulse:{serial}")),
        model: match model {
            Some(Model::Dot) => "SidePulse Dot".into(),
            Some(Model::Pro) => "SidePulse Pro".into(),
            None => name.into_owned(),
        },
        version: status.version(model).to_owned(),
        serial: serial.to_owned(),
        connection: "drive".into(),
        led_count: Some(if model == Some(Model::Dot) { 2 } else { 8 }),
    })
}

fn usb_device(address: DotAddress, info: &DotInfo) -> Device {
    let selector = address.selector();
    Device {
        root: selector.clone(),
        target: selector.clone(),
        reason: "USB control".into(),
        device_id: Some(if info.serial == "unassigned" {
            selector
        } else {
            format!("sidepulse:{}", info.serial)
        }),
        model: "SidePulse Dot".into(),
        version: info.version.clone(),
        serial: info.serial.clone(),
        connection: "USB".into(),
        led_count: Some(info.led_count),
    }
}

fn connected_dots(hardware: &dyn Hardware, stop: &StopFlag) -> Vec<(DotAddress, DotInfo)> {
    let mut addresses = hardware.dots();
    addresses.sort_unstable();
    addresses.dedup();
    addresses
        .into_iter()
        .take_while(|_| !stop.is_requested())
        .filter_map(|address| {
            let mut pipe = hardware.open_dot(address).ok()?;
            Some((address, usb::read_info(pipe.as_mut()).ok()?))
        })
        .collect()
}

pub fn find_devices(hardware: &dyn Hardware, stop: &StopFlag) -> Vec<Device> {
    let mut volumes = hardware.volumes();
    volumes.sort_by_key(|volume| {
        volume
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    });
    let mut devices: Vec<Device> = volumes
        .iter()
        .take_while(|_| !stop.is_requested())
        .filter_map(|volume| mounted_device(hardware, volume))
        .collect();
    let dots = connected_dots(hardware, stop);
    let is_mounted = |serial: &str| {
        serial != "unassigned" && devices.iter().any(|device| device.serial == serial)
    };
    let unmatched: Vec<_> = dots
        .iter()
        .filter(|(_, info)| !is_mounted(&info.serial))
        .collect();
    if unmatched.is_empty() {
        return devices;
    }
    let is_on_usb = |device: &&Device| {
        device.serial != "unassigned" && dots.iter().any(|(_, info)| info.serial == device.serial)
    };
    let mounted_dots: Vec<Option<DotAddress>> = devices
        .iter()
        .filter(|device| device.model == "SidePulse Dot" && !is_on_usb(device))
        .map(|device| hardware.dot_of_volume(Path::new(&device.root)))
        .collect();
    let is_a_mount_unresolved = mounted_dots.contains(&None);
    let mounted: HashSet<DotAddress> = mounted_dots.into_iter().flatten().collect();
    let on_usb: Vec<Device> = unmatched
        .into_iter()
        .filter(|(address, info)| {
            let may_be_mounted = is_a_mount_unresolved && info.is_legacy;
            !mounted.contains(address) && !may_be_mounted
        })
        .map(|(address, info)| usb_device(*address, info))
        .collect();
    devices.extend(on_usb);
    devices
}

pub struct Finder {
    hardware: Arc<dyn Hardware>,
    take_change: Box<dyn FnMut() -> bool + Send>,
    stop: StopFlag,
}

impl Finder {
    pub fn new(
        hardware: Arc<dyn Hardware>,
        take_change: Box<dyn FnMut() -> bool + Send>,
        stop: StopFlag,
    ) -> Self {
        Self {
            hardware,
            take_change,
            stop,
        }
    }
}

impl DeviceFinder for Finder {
    fn changed_devices(&mut self) -> Option<Result<Vec<Device>, String>> {
        if !(self.take_change)() {
            return None;
        }
        let devices = find_devices(self.hardware.as_ref(), &self.stop);
        (!self.stop.is_requested()).then_some(Ok(devices))
    }

    fn keep_alive(&mut self, device: &Device) -> Result<(), String> {
        let root = Path::new(&device.root);
        let _lock = self
            .hardware
            .lock(root)
            .map_err(|error| error.to_string())?;
        self.hardware
            .read_uncached(&root.join(STATUS_FILE_NAME), KEEPALIVE_BYTES)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

fn refused(error: impl ToString) -> WriteError {
    WriteError::Refused(error.to_string())
}

fn send_to_dot(
    hardware: &dyn Hardware,
    address: DotAddress,
    program: &[u8],
) -> Result<(), WriteError> {
    let mut pipe = hardware.open_dot(address).map_err(refused)?;
    let mut random_id = || (hardware.random() >> 16) as u16;
    usb::write_program(
        pipe.as_mut(),
        program,
        hardware.clock().as_mut(),
        &mut random_id,
    )
}

fn send_to_pro(hardware: &dyn Hardware, volume: &Path, program: &[u8]) -> Result<(), WriteError> {
    let mut file = hardware.open_control_file(volume).map_err(refused)?;
    read2me::write_program(
        file.as_mut(),
        program,
        hardware.clock().as_mut(),
        &mut || hardware.random(),
    )
}

pub struct Leds {
    hardware: Arc<dyn Hardware>,
    uncertain: HashMap<String, String>,
}

impl Leds {
    pub fn new(hardware: Arc<dyn Hardware>) -> Self {
        Self {
            hardware,
            uncertain: HashMap::new(),
        }
    }

    fn send_once(
        &mut self,
        target: &str,
        program: &str,
        send: impl FnOnce(&dyn Hardware, &[u8]) -> Result<(), WriteError>,
    ) -> Result<(), String> {
        if self
            .uncertain
            .get(target)
            .is_some_and(|sent| sent == program)
        {
            return Err(
                "Previous LED command has an uncertain result; automatic replay stopped.".into(),
            );
        }
        self.uncertain.remove(target);
        let result = send(self.hardware.as_ref(), program.as_bytes());
        if matches!(result, Err(WriteError::Uncertain(_))) {
            self.uncertain.insert(target.to_owned(), program.to_owned());
        }
        result.map_err(|error| error.to_string())
    }

    fn write_read_only(
        &mut self,
        volume: &Path,
        target: &str,
        program: &str,
    ) -> Result<(), String> {
        match read_status_file(self.hardware.as_ref(), volume).read_only_model()? {
            Model::Dot => {
                let address = self
                    .hardware
                    .dot_of_volume(volume)
                    .ok_or("Cannot match the Dot to its USB connection.")?;
                self.send_once(target, program, |hardware, program| {
                    send_to_dot(hardware, address, program)
                })
            }
            Model::Pro => self.send_once(target, program, |hardware, program| {
                send_to_pro(hardware, volume, program)
            }),
        }
    }

    fn write_volume(&mut self, target: &str, program: &str) -> Result<(), String> {
        let path = Path::new(target);
        let volume = path.parent().ok_or("device target has no parent")?;
        let _lock = self
            .hardware
            .lock(volume)
            .map_err(|error| error.to_string())?;
        match self.hardware.write_file(path, program) {
            Ok(()) => Ok(()),
            Err(FileError::Denied) => self
                .write_read_only(volume, target, program)
                .map_err(|error| format!("Read-only LED control failed for {target}: {error}")),
            Err(FileError::Failed(error)) => Err(error.to_string()),
        }
    }
}

impl LedWriter for Leds {
    fn write(&mut self, program: &str, target: &str) -> Result<String, String> {
        let program = normalize_led_text(program);
        validate_led_text(&program).map_err(|error| error.to_string())?;
        if DotAddress::is_selector(target) {
            let address = DotAddress::parse(target).ok_or("Invalid USB Dot selector")?;
            let _lock = self
                .hardware
                .lock(Path::new(target))
                .map_err(|error| error.to_string())?;
            self.send_once(target, &program, |hardware, program| {
                send_to_dot(hardware, address, program)
            })
            .map_err(|error| format!("USB LED control failed for {target}: {error}"))?;
        } else {
            self.write_volume(target, &program)?;
        }
        Ok(target.to_owned())
    }
}
