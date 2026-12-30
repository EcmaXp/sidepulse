use std::any::Any;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use nusb::MaybeFuture;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};
use sidepulse_device::read2me::ControlFile;
use sidepulse_device::transport::Clock;
use sidepulse_device::usb::{
    CONTROL_INDEX, ControlPipe, DotAddress, PRODUCT_ID, TRANSFER_TIMEOUT, TransferError, VENDOR_ID,
};

use super::registry;
use super::uncached::UncachedFile;
use crate::devices::{FileError, Hardware};
use crate::files::{lock_device, write_synced};

const MOUNT_ROOT: &str = "/Volumes";
const CONTROL_FILE_NAME: &str = "setup.html";

pub struct ConnectedDevices {
    locks: PathBuf,
}

impl ConnectedDevices {
    pub fn new(locks: &Path) -> Self {
        Self {
            locks: locks.to_path_buf(),
        }
    }
}

struct UsbPipe(nusb::Device);

fn transfer_error(error: nusb::transfer::TransferError) -> TransferError {
    match error {
        nusb::transfer::TransferError::Stall => TransferError::Stalled,
        error => TransferError::Failed(format!("USB: {error}")),
    }
}

impl ControlPipe for UsbPipe {
    fn read(&mut self, request: u8, length: u16) -> Result<Vec<u8>, TransferError> {
        let transfer = ControlIn {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request,
            value: 0,
            index: CONTROL_INDEX,
            length,
        };
        let data = self
            .0
            .control_in(transfer, TRANSFER_TIMEOUT)
            .wait()
            .map_err(transfer_error)?;
        if data.len() == usize::from(length) {
            Ok(data)
        } else {
            Err(TransferError::Failed("short USB transfer".into()))
        }
    }

    fn write(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), TransferError> {
        let transfer = ControlOut {
            control_type: ControlType::Vendor,
            recipient: Recipient::Device,
            request,
            value,
            index: CONTROL_INDEX,
            data,
        };
        self.0
            .control_out(transfer, TRANSFER_TIMEOUT)
            .wait()
            .map_err(transfer_error)
    }
}

fn address_of(device: &nusb::DeviceInfo) -> DotAddress {
    DotAddress::at_location(device.location_id(), device.device_address())
}

fn connected_dots() -> Result<Vec<nusb::DeviceInfo>, nusb::Error> {
    let devices = nusb::list_devices().wait()?;
    Ok(devices
        .filter(|device| device.vendor_id() == VENDOR_ID && device.product_id() == PRODUCT_ID)
        .collect())
}

struct SystemClock(Instant);

impl Clock for SystemClock {
    fn now(&mut self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&mut self, time: Duration) {
        thread::sleep(time);
    }
}

impl Hardware for ConnectedDevices {
    fn volumes(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(MOUNT_ROOT) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_uncached(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        UncachedFile::open(path)?.read_start(limit)
    }

    fn write_file(&self, target: &Path, program: &str) -> Result<(), FileError> {
        write_synced(target, program)
    }

    fn open_control_file(&self, volume: &Path) -> io::Result<Box<dyn ControlFile>> {
        let file = UncachedFile::control_file(&volume.join(CONTROL_FILE_NAME))?;
        Ok(Box::new(file))
    }

    fn dots(&self) -> Vec<DotAddress> {
        let dots = connected_dots().unwrap_or_default();
        dots.iter().map(address_of).collect()
    }

    fn open_dot(&self, address: DotAddress) -> Result<Box<dyn ControlPipe>, TransferError> {
        let failed = |error: nusb::Error| TransferError::Failed(format!("USB: {error}"));
        let mut dots = connected_dots().map_err(failed)?;
        dots.retain(|dot| address_of(dot) == address);
        let [dot] = dots.as_slice() else {
            return Err(TransferError::Failed(format!(
                "expected one Dot at {}, found {}",
                address.selector(),
                dots.len()
            )));
        };
        let device = dot.open().wait().map_err(failed)?;
        Ok(Box::new(UsbPipe(device)))
    }

    fn dot_of_volume(&self, volume: &Path) -> Option<DotAddress> {
        registry::dot_of_volume(volume)
    }

    fn lock(&self, root: &Path) -> io::Result<Box<dyn Any>> {
        Ok(Box::new(lock_device(&self.locks, root)?))
    }

    fn clock(&self) -> Box<dyn Clock> {
        Box::new(SystemClock(Instant::now()))
    }

    fn random(&self) -> u32 {
        unsafe { libc::arc4random() }
    }
}
