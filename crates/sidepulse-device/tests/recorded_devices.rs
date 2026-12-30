use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use sidepulse_device::read2me::{self, BLOCK_BYTES, ControlFile};
use sidepulse_device::status_file::StatusFile;
use sidepulse_device::temperature;
use sidepulse_device::transport::{Clock, WriteError};
use sidepulse_device::usb::{self, ControlPipe, DotAddress, TransferError};

const STATUS_BLOCK: usize = 18;

#[derive(Default)]
struct FakeClock(Duration);

impl Clock for FakeClock {
    fn now(&mut self) -> Duration {
        self.0
    }

    fn sleep(&mut self, time: Duration) {
        self.0 += time;
    }
}

fn recorded(name: &str, committed: &str) -> Vec<Value> {
    let text = match std::env::var("SIDEPULSE_RECORDED_CASES") {
        Ok(folder) => std::fs::read_to_string(format!("{folder}/{name}"))
            .unwrap_or_else(|_| committed.to_owned()),
        Err(_) => committed.to_owned(),
    };
    let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!cases.is_empty());
    cases
}

fn bytes(hex: &Value) -> Vec<u8> {
    let hex = hex.as_str().unwrap();
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

fn ids(case: &Value) -> impl Iterator<Item = u64> {
    let ids: Vec<u64> = case["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    ids.into_iter()
}

struct RecordedPipe(VecDeque<Value>);

impl RecordedPipe {
    fn of(case: &Value) -> Self {
        Self(case["transfers"].as_array().unwrap().clone().into())
    }

    fn next(&mut self, request: u8) -> Value {
        let transfer = self.0.pop_front().expect("Python made no further transfer");
        assert_eq!(transfer["request"], request);
        transfer
    }

    fn reply(transfer: &Value) -> Result<Vec<u8>, TransferError> {
        match transfer["error"].as_str() {
            Some("stalled") => Err(TransferError::Stalled),
            Some(error) => Err(TransferError::Failed(error.into())),
            None => Ok(bytes(&transfer["reply"])),
        }
    }
}

impl ControlPipe for RecordedPipe {
    fn read(&mut self, request: u8, length: u16) -> Result<Vec<u8>, TransferError> {
        let transfer = self.next(request);
        assert_eq!(transfer["length"], length);
        Self::reply(&transfer)
    }

    fn write(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), TransferError> {
        let transfer = self.next(request);
        assert_eq!(transfer["value"], value);
        assert_eq!(bytes(&transfer["data"]), data);
        Self::reply(&transfer).map(|_| ())
    }
}

#[test]
fn a_dot_gets_the_same_transfers_as_from_python() {
    let cases = recorded(
        "python-dot-transfers.json",
        include_str!("../resources/parity/python-dot-transfers.json"),
    );
    for case in cases {
        let mut pipe = RecordedPipe::of(&case);
        if case["kind"] == "info" {
            let info = usb::read_info(&mut pipe).ok();
            let found = case["found"].as_array().unwrap().first();
            assert_eq!(info.is_some(), found.is_some(), "{case}");
            if let (Some(info), Some(found)) = (info, found) {
                assert_eq!(found["version"], info.version.as_str());
                assert_eq!(found["serial"], info.serial.as_str());
                assert_eq!(found["led_count"], info.led_count);
                assert_eq!(found["is_legacy"], info.is_legacy);
            }
        } else {
            let mut ids = ids(&case);
            let result = usb::write_program(
                &mut pipe,
                &bytes(&case["program"]),
                &mut FakeClock::default(),
                &mut || ids.next().unwrap() as u16,
            );
            let result = match result {
                Ok(()) => "ok",
                Err(WriteError::Refused(_)) => "refused",
                Err(WriteError::Uncertain(_)) => "uncertain",
            };
            assert_eq!(case["result"], result, "{case}");
        }
        assert!(pipe.0.is_empty(), "{case}");
    }
}

struct RecordedFile {
    blocks: VecDeque<(u64, String)>,
    sent: Vec<u8>,
}

impl ControlFile for RecordedFile {
    fn read_block(&mut self, block: usize) -> io::Result<Vec<u8>> {
        let mut data = vec![0; BLOCK_BYTES];
        if block != STATUS_BLOCK {
            self.sent.push(block as u8);
            return Ok(data);
        }
        let (left, text) = self.blocks.front_mut().expect("Python read no further");
        let envelope = format!("<!--READ2ME1:{text}-->\n");
        data[256..256 + envelope.len()].copy_from_slice(envelope.as_bytes());
        *left -= 1;
        if *left == 0 {
            self.blocks.pop_front();
        }
        Ok(data)
    }
}

#[test]
fn a_pro_that_denies_writes_gets_the_same_reads_as_from_python() {
    let cases = recorded(
        "python-pro-uploads.json",
        include_str!("../resources/parity/python-pro-uploads.json"),
    );
    for case in cases {
        let blocks = case["blocks"].as_array().unwrap().iter();
        let mut file = RecordedFile {
            blocks: blocks
                .map(|row| {
                    (
                        row[0].as_u64().unwrap(),
                        row[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect(),
            sent: Vec::new(),
        };
        let mut ids = ids(&case);
        let result = read2me::write_program(
            &mut file,
            &bytes(&case["program"]),
            &mut FakeClock::default(),
            &mut || ids.next().unwrap() as u32,
        );
        assert_eq!(case["is_written"], result.is_ok(), "{result:?}");
        assert_eq!(case["sent"], file.sent.len());
        let digest: String = Sha256::digest(&file.sent)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(case["sent_sha256"], digest.as_str());
        assert!(file.blocks.is_empty());
    }
}

#[test]
fn a_status_file_allows_read_only_control_as_in_python() {
    let cases = recorded(
        "python-status-files.json",
        include_str!("../resources/parity/python-status-files.json"),
    );
    for case in cases {
        let status = StatusFile::parse(case["status"].as_str().unwrap().as_bytes());
        let model = status.read_only_model().ok();
        let model = model.map(|model| format!("{model:?}"));
        assert_eq!(case["read_only_model"].as_str(), model.as_deref(), "{case}");
    }
}

#[test]
fn a_temperature_is_read_as_in_python() {
    let cases = recorded(
        "python-temperatures.json",
        include_str!("../resources/parity/python-temperatures.json"),
    );
    for case in cases {
        let data_type = case["type"]
            .as_str()
            .unwrap()
            .as_bytes()
            .try_into()
            .unwrap();
        let value = temperature::decode(data_type, &bytes(&case["data"]));
        assert_eq!(case["value"].as_f64(), value, "{case}");
    }
}

#[test]
fn a_selector_names_one_address_and_nothing_else() {
    let address = DotAddress::at_location(0x1420_0000, 7);
    assert_eq!(address.selector(), "/dev/sidepulse-usb/Dot-020-007");
    assert_eq!(DotAddress::parse(&address.selector()), Some(address));
    for wrong in [
        "/dev/sidepulse-usb/Dot-020-000",
        "/dev/sidepulse-usb/Dot-020-128",
        "/dev/sidepulse-usb/Dot-256-001",
        "/dev/sidepulse-usb/Dot-20-7",
        "/dev/sidepulse-usb/Dot-020-007/x",
        "/dev/sidepulse-usb/Dot-020-+07",
        "/dev/sidepulse-usb/",
        "/Volumes/PulseDot/LEDS.LED",
    ] {
        assert_eq!(DotAddress::parse(wrong), None, "{wrong}");
    }
}
