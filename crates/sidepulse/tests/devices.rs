use std::any::Any;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use sidepulse::devices::{FileError, Finder, Hardware, Leds, find_devices};
use sidepulse::outputs::LedWriter;
use sidepulse::runtime::DeviceFinder;
use sidepulse::stop::StopFlag;
use sidepulse_device::read2me::ControlFile;
use sidepulse_device::transport::Clock;
use sidepulse_device::usb::{ControlPipe, DotAddress, TransferError};

const DOT: DotAddress = DotAddress {
    bus: 20,
    address: 3,
};

#[derive(Default)]
struct Desk {
    volumes: Vec<PathBuf>,
    files: HashMap<PathBuf, String>,
    dots: HashMap<DotAddress, FakeDot>,
    volume_dots: HashMap<PathBuf, DotAddress>,
    is_read_only: bool,
    is_answer_lost: bool,
    log: Arc<Mutex<Vec<String>>>,
    stops_at_first_access: Option<StopFlag>,
}

#[derive(Clone)]
struct FakeDot {
    version: String,
    serial: u32,
    is_legacy: bool,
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

fn desk_of(case: &Value) -> Desk {
    let mut desk = Desk::default();
    for volume in case["volumes"].as_array().unwrap() {
        if volume["is_folder"] == false {
            continue;
        }
        let root = Path::new("/mounts").join(volume["name"].as_str().unwrap());
        if let Some(status) = volume["status"].as_str() {
            desk.files.insert(root.join("STATUS.TXT"), status.into());
        }
        if volume["has_leds"] == true {
            desk.files.insert(root.join("LEDS.LED"), "off".into());
        }
        if let Some(address) = case["addresses"][volume["name"].as_str().unwrap()].as_u64() {
            let address = address as u8;
            desk.volume_dots
                .insert(root.clone(), DotAddress { bus: 20, address });
        }
        desk.volumes.push(root);
    }
    desk
}

fn number_of(serial: &str) -> u32 {
    serial
        .strip_prefix("SPD-")
        .map_or(0, |number| number.parse().unwrap())
}

#[test]
fn devices_are_found_as_in_python() {
    let committed = include_str!("../resources/parity/python-discoveries.json");
    let text = match std::env::var("SIDEPULSE_RECORDED_CASES") {
        Ok(folder) => std::fs::read_to_string(format!("{folder}/python-discoveries.json"))
            .unwrap_or_else(|_| committed.to_owned()),
        Err(_) => committed.to_owned(),
    };
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let mut desk = desk_of(&case);
        for dot in case["dots"].as_array().unwrap() {
            let address = DotAddress {
                bus: dot["bus"].as_u64().unwrap() as u8,
                address: dot["address"].as_u64().unwrap() as u8,
            };
            desk.dots.insert(
                address,
                FakeDot {
                    version: dot["version"].as_str().unwrap().into(),
                    serial: number_of(dot["serial"].as_str().unwrap()),
                    is_legacy: dot["is_legacy"].as_bool().unwrap(),
                },
            );
        }
        let found: Vec<Value> = find_devices(&desk, &StopFlag::default())
            .iter()
            .map(sidepulse::outputs::Device::to_json)
            .collect();
        assert_eq!(case["devices"], Value::Array(found), "{case}");
    }
}

fn written(desk: Desk, programs: &[&str], target: &str) -> (Vec<Result<String, String>>, String) {
    let log = Arc::clone(&desk.log);
    let mut leds = Leds::new(Arc::new(desk));
    let results = programs
        .iter()
        .map(|program| leds.write(program, target))
        .collect();
    let log = log.lock().unwrap().join("\n");
    (results, log)
}

fn dot() -> FakeDot {
    FakeDot {
        version: "1.1.17".into(),
        serial: 1,
        is_legacy: false,
    }
}

#[test]
fn a_program_goes_into_the_file_under_the_lock_of_the_volume() {
    let target = "/mounts/SidePulse/LEDS.LED";
    let (results, log) = written(Desk::default(), &["off"], target);
    assert_eq!(results, [Ok(target.to_owned())]);
    assert_eq!(
        log,
        "lock /mounts/SidePulse\nwrite /mounts/SidePulse/LEDS.LED off\nunlock"
    );
}

#[test]
fn a_dot_on_usb_gets_the_program_under_the_lock_of_its_selector() {
    let desk = Desk {
        dots: HashMap::from([(DOT, dot())]),
        ..Desk::default()
    };
    let (results, log) = written(desk, &["off"], &DOT.selector());
    assert_eq!(results, [Ok(DOT.selector())]);
    assert_eq!(
        log,
        format!("lock {0}\nopen {0}\nusb off\nunlock", DOT.selector())
    );
}

#[test]
fn a_program_with_an_uncertain_result_is_not_sent_twice() {
    let desk = Desk {
        dots: HashMap::from([(DOT, dot())]),
        is_answer_lost: true,
        ..Desk::default()
    };
    let (results, log) = written(desk, &["off", "off", "#FF0000", "off"], &DOT.selector());
    assert!(results.iter().all(Result::is_err));
    let sent: Vec<_> = log.lines().filter(|line| line.starts_with("usb")).collect();
    assert_eq!(sent, ["usb off", "usb #FF0000", "usb off"]);
}

#[test]
fn a_volume_that_denies_writes_is_reached_by_the_transport_of_its_model() {
    let root = PathBuf::from("/mounts/PulseDot");
    let status = |text: &str| HashMap::from([(root.join("STATUS.TXT"), text.to_owned())]);
    let read_only = |text: &str| Desk {
        dots: HashMap::from([(DOT, dot())]),
        volume_dots: HashMap::from([(root.clone(), DOT)]),
        files: status(text),
        is_read_only: true,
        ..Desk::default()
    };
    let target = "/mounts/PulseDot/LEDS.LED";
    let (results, log) = written(read_only("app_version 1.1.17"), &["off"], target);
    assert_eq!(results, [Ok(target.to_owned())]);
    assert!(log.contains("usb off"));

    let pro = "release_version 1.1.18\nfirmware_version 3";
    let (results, log) = written(read_only(pro), &["off"], target);
    assert!(results[0].is_err());
    assert!(log.contains("control file") && !log.contains("usb"));

    let (results, log) = written(read_only("app_version 1.0.9"), &["off"], target);
    assert!(
        results[0]
            .as_ref()
            .is_err_and(|error| error.contains("1.1 or newer"))
    );
    assert!(!log.contains("usb") && !log.contains("control file"));
}

#[test]
fn a_program_that_is_too_long_reaches_no_device() {
    let long = "x".repeat(513);
    let (results, log) = written(Desk::default(), &[&long, ""], "/mounts/SidePulse/LEDS.LED");
    assert!(results.iter().all(Result::is_err));
    assert_eq!(log, "");
}

#[test]
fn devices_are_searched_only_after_a_change() {
    let mut changes = [true, false, true].into_iter();
    let take_change = Box::new(move || changes.next().unwrap());
    let mut finder = Finder::new(Arc::new(Desk::default()), take_change, StopFlag::default());
    assert!(finder.changed_devices().is_some());
    assert!(finder.changed_devices().is_none());
    assert!(finder.changed_devices().is_some());
}

#[test]
fn a_pro_is_kept_alive_by_one_read_under_its_lock() {
    let root = PathBuf::from("/mounts/SidePulse");
    let desk = Desk {
        volumes: vec![root.clone()],
        files: HashMap::from([(root.join("STATUS.TXT"), "release_version 1".into())]),
        ..Desk::default()
    };
    let device = find_devices(&desk, &StopFlag::default()).remove(0);
    let log = Arc::clone(&desk.log);
    log.lock().unwrap().clear();
    let mut finder = Finder::new(Arc::new(desk), Box::new(|| false), StopFlag::default());
    assert!(finder.keep_alive(&device).is_ok());
    assert_eq!(
        log.lock().unwrap().join("\n"),
        "lock /mounts/SidePulse\nread /mounts/SidePulse/STATUS.TXT\nunlock"
    );
    let mut empty = Finder::new(
        Arc::new(Desk::default()),
        Box::new(|| false),
        StopFlag::default(),
    );
    assert!(empty.keep_alive(&device).is_err());
}

#[test]
fn a_stop_ends_the_search_before_the_next_device() {
    let volumes = ["a", "b", "c"].map(|name| Path::new("/mounts").join(name));
    let statuses = volumes
        .iter()
        .map(|root| (root.join("STATUS.TXT"), "release_version 1".into()));
    let dots = (1..4).map(|address| (DotAddress { bus: 20, address }, dot()));
    for has_volumes in [true, false] {
        let stop = StopFlag::default();
        let desk = Desk {
            volumes: if has_volumes {
                volumes.to_vec()
            } else {
                Vec::new()
            },
            files: statuses.clone().collect(),
            dots: dots.clone().collect(),
            stops_at_first_access: Some(stop.clone()),
            ..Desk::default()
        };
        let log = Arc::clone(&desk.log);
        let mut finder = Finder::new(Arc::new(desk), Box::new(|| true), stop);
        assert!(finder.changed_devices().is_none());
        assert_eq!(log.lock().unwrap().len(), 1);
    }
}
