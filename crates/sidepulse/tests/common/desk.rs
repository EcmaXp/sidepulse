use std::any::Any;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sidepulse::devices::{FileError, Hardware};
use sidepulse::stop::StopFlag;
use sidepulse_device::read2me::ControlFile;
use sidepulse_device::transport::Clock;
use sidepulse_device::usb::{ControlPipe, DotAddress, TransferError};

#[derive(Default)]
pub struct Desk {
    pub volumes: Vec<PathBuf>,
    pub files: HashMap<PathBuf, String>,
    pub dots: HashMap<DotAddress, FakeDot>,
    pub volume_dots: HashMap<PathBuf, DotAddress>,
    pub is_read_only: bool,
    pub is_answer_lost: bool,
    pub log: Arc<Mutex<Vec<String>>>,
    pub stops_at_first_access: Option<StopFlag>,
}

#[derive(Clone)]
pub struct FakeDot {
    pub version: String,
    pub serial: u32,
    pub is_legacy: bool,
}

struct FakePipe {
    dot: FakeDot,
    last_id: u16,
    length: u16,
    applied: u16,
    is_answer_lost: bool,
    log: Arc<Mutex<Vec<String>>>,
}

impl ControlPipe for FakePipe {
    fn read(&mut self, request: u8, _length: u16) -> Result<Vec<u8>, TransferError> {
        if request == 0x54 {
            if self.dot.is_legacy {
                return Err(TransferError::Stalled);
            }
            let mut info = b"SPI1".to_vec();
            info.extend([1, 5, 2, 0]);
            info.extend(self.dot.serial.to_le_bytes());
            info.extend(self.dot.version.as_bytes());
            info.resize(48, 0);
            return Ok(info);
        }
        if self.is_answer_lost && self.applied > 0 {
            return Err(TransferError::Failed("gone".into()));
        }
        let mut status = b"SPC2".to_vec();
        status.extend(self.last_id.to_le_bytes());
        status.extend([if self.applied > 0 { 3 } else { 0 }, 0]);
        for number in [self.length, self.length, self.applied, 0] {
            status.extend(number.to_le_bytes());
        }
        Ok(status)
    }

    fn write(&mut self, _request: u8, value: u16, data: &[u8]) -> Result<(), TransferError> {
        self.last_id = value;
        self.length = data.len() as u16;
        self.applied += 1;
        let program = String::from_utf8_lossy(data);
        self.log.lock().unwrap().push(format!("usb {program}"));
        Ok(())
    }
}

struct FakeClock(Duration);

impl Clock for FakeClock {
    fn now(&mut self) -> Duration {
        self.0
    }

    fn sleep(&mut self, time: Duration) {
        self.0 += time;
    }
}

struct Unlock(Arc<Mutex<Vec<String>>>);

impl Drop for Unlock {
    fn drop(&mut self) {
        self.0.lock().unwrap().push("unlock".into());
    }
}

impl Desk {
    fn stop_if_asked(&self) {
        if let Some(stop) = &self.stops_at_first_access {
            stop.request();
        }
    }

    fn note(&self, line: String) {
        self.log.lock().unwrap().push(line);
    }
}

impl Hardware for Desk {
    fn volumes(&self) -> Vec<PathBuf> {
        self.volumes.clone()
    }

    fn exists(&self, path: &Path) -> bool {
        self.files.contains_key(path)
    }

    fn read_uncached(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        self.note(format!("read {}", path.display()));
        self.stop_if_asked();
        let text = self.files.get(path).ok_or(io::ErrorKind::NotFound)?;
        Ok(text.bytes().take(limit).collect())
    }

    fn write_file(&self, target: &Path, program: &str) -> Result<(), FileError> {
        if self.is_read_only {
            return Err(FileError::Denied);
        }
        self.note(format!("write {} {program}", target.display()));
        Ok(())
    }

    fn open_control_file(&self, _volume: &Path) -> io::Result<Box<dyn ControlFile>> {
        self.note("control file".into());
        Err(io::ErrorKind::NotFound.into())
    }

    fn dots(&self) -> Vec<DotAddress> {
        self.dots.keys().copied().collect()
    }

    fn open_dot(&self, address: DotAddress) -> Result<Box<dyn ControlPipe>, TransferError> {
        self.note(format!("open {}", address.selector()));
        self.stop_if_asked();
        let dot = self.dots.get(&address).cloned();
        Ok(Box::new(FakePipe {
            dot: dot.ok_or(TransferError::Failed("no Dot".into()))?,
            last_id: 0,
            length: 0,
            applied: 0,
            is_answer_lost: self.is_answer_lost,
            log: Arc::clone(&self.log),
        }))
    }

    fn dot_of_volume(&self, volume: &Path) -> Option<DotAddress> {
        self.volume_dots.get(volume).copied()
    }

    fn lock(&self, root: &Path) -> io::Result<Box<dyn Any>> {
        self.note(format!("lock {}", root.display()));
        Ok(Box::new(Unlock(Arc::clone(&self.log))))
    }

    fn clock(&self) -> Box<dyn Clock> {
        Box::new(FakeClock(Duration::ZERO))
    }

    fn random(&self) -> u32 {
        0x1234_5678
    }
}
