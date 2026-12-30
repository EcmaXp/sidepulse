use std::fmt;
use std::time::Duration;

use crate::MAX_LED_BYTES;
use crate::transport::{Clock, WriteError};

pub const VENDOR_ID: u16 = 0x1a86;
pub const PRODUCT_ID: u16 = 0xfe10;
pub const CONTROL_INDEX: u16 = 0x5350;
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(1);

const ROOT: &str = "/dev/sidepulse-usb/";
const WRITE_LEDS: u8 = 0x50;
const READ_STATUS: u8 = 0x51;
const READ_INFO: u8 = 0x54;
const STATUS_BYTES: u16 = 16;
const INFO_BYTES: u16 = 48;
const ANSWER_LIMIT: Duration = Duration::from_secs(2);
const ANSWER_INTERVAL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferError {
    Stalled,
    Failed(String),
}

impl fmt::Display for TransferError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stalled => formatter.write_str("the Dot refused the request"),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

pub trait ControlPipe {
    fn read(&mut self, request: u8, length: u16) -> Result<Vec<u8>, TransferError>;
    fn write(&mut self, request: u8, value: u16, data: &[u8]) -> Result<(), TransferError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DotAddress {
    pub bus: u8,
    pub address: u8,
}

impl DotAddress {
    pub fn at_location(location: u32, address: u8) -> Self {
        Self {
            bus: location.to_be_bytes()[0],
            address,
        }
    }

    pub fn selector(self) -> String {
        format!("{ROOT}Dot-{:03}-{:03}", self.bus, self.address)
    }

    pub fn is_selector(target: &str) -> bool {
        target.starts_with(ROOT)
    }

    pub fn parse(target: &str) -> Option<Self> {
        let (bus, address) = target
            .strip_prefix(ROOT)?
            .strip_prefix("Dot-")?
            .split_once('-')?;
        let number = |text: &str| {
            let is_number = text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| text.parse().ok()).flatten()
        };
        let found = Self {
            bus: number(bus)?,
            address: number(address)?,
        };
        (1..=127).contains(&found.address).then_some(found)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Receiving,
    Busy,
    Applied,
    Invalid,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Status {
    id: u16,
    state: State,
    length: u16,
    received: u16,
    applied: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotInfo {
    pub version: String,
    pub serial: String,
    pub led_count: usize,
    pub is_legacy: bool,
}

fn word(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn decode_status(data: &[u8]) -> Result<Status, TransferError> {
    let invalid = |reason: &str| Err(TransferError::Failed(reason.to_owned()));
    if data.len() != usize::from(STATUS_BYTES) || !data.starts_with(b"SPC2") {
        return invalid("not a SidePulse USB-control v2 response");
    }
    let state = match data[6] {
        0 => State::Idle,
        1 => State::Receiving,
        2 => State::Busy,
        3 => State::Applied,
        4 => State::Invalid,
        5 => State::Aborted,
        _ => return invalid("invalid USB-control status"),
    };
    let status = Status {
        id: word(data, 4),
        state,
        length: word(data, 8),
        received: word(data, 10),
        applied: word(data, 12),
    };
    if data[7] != 0 || usize::from(status.length) > MAX_LED_BYTES || status.received > status.length
    {
        return invalid("invalid USB-control status");
    }
    Ok(status)
}

fn decode_info(data: &[u8]) -> Result<DotInfo, TransferError> {
    let invalid = |reason: &str| Err(TransferError::Failed(reason.to_owned()));
    let is_envelope = data.len() == usize::from(INFO_BYTES)
        && data.starts_with(b"SPI1")
        && data[4] == 1
        && matches!(data[5], 1 | 2 | 3 | 5)
        && matches!(data[6], 2 | 4)
        && data[7] <= 7
        && data[43..].iter().all(|byte| *byte == 0);
    if !is_envelope {
        return invalid("invalid or truncated USB device-info response");
    }
    let version: Vec<u8> = data[12..44]
        .iter()
        .copied()
        .take_while(|byte| *byte != 0)
        .collect();
    if version.is_empty() || !version.iter().all(u8::is_ascii_graphic) {
        return invalid("invalid USB device-info text");
    }
    let serial = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    Ok(DotInfo {
        version: version.into_iter().map(char::from).collect(),
        serial: if serial == 0 {
            "unassigned".into()
        } else {
            format!("SPD-{serial:06}")
        },
        led_count: usize::from(data[6]),
        is_legacy: false,
    })
}

fn read_status(pipe: &mut dyn ControlPipe) -> Result<Status, TransferError> {
    decode_status(&pipe.read(READ_STATUS, STATUS_BYTES)?)
}

pub fn read_info(pipe: &mut dyn ControlPipe) -> Result<DotInfo, TransferError> {
    match pipe.read(READ_INFO, INFO_BYTES) {
        Ok(data) => decode_info(&data),
        Err(TransferError::Stalled) => {
            read_status(pipe)?;
            Ok(DotInfo {
                version: "unknown".into(),
                serial: "unassigned".into(),
                led_count: 2,
                is_legacy: true,
            })
        }
        Err(error) => Err(error),
    }
}

pub fn write_program(
    pipe: &mut dyn ControlPipe,
    program: &[u8],
    clock: &mut dyn Clock,
    random_id: &mut dyn FnMut() -> u16,
) -> Result<(), WriteError> {
    let Some(length) = u16::try_from(program.len())
        .ok()
        .filter(|length| (1..=MAX_LED_BYTES).contains(&usize::from(*length)))
    else {
        return Err(WriteError::Refused(
            "USB control accepts 1..512 bytes of LED text".into(),
        ));
    };
    let before = read_status(pipe).map_err(|error| WriteError::Refused(error.to_string()))?;
    if before.state == State::Busy {
        return Err(WriteError::Refused("another LED command is pending".into()));
    }
    let id = loop {
        let id = random_id();
        if id != 0 && id != before.id {
            break id;
        }
    };
    let sent = pipe.write(WRITE_LEDS, id, program);
    let deadline = clock.now() + ANSWER_LIMIT;
    loop {
        let status = read_status(pipe).map_err(|error| {
            WriteError::Uncertain(format!("the answer to the LED command was lost: {error}"))
        })?;
        if status.id == id && !matches!(status.state, State::Busy | State::Receiving) {
            let is_applied = status.state == State::Applied
                && status.length == length
                && status.received == length
                && status.applied == before.applied.wrapping_add(1);
            return match status.state {
                _ if is_applied => Ok(()),
                State::Invalid | State::Aborted => Err(WriteError::Refused(format!(
                    "LED command was not applied: {status:?}"
                ))),
                _ => Err(WriteError::Uncertain(format!(
                    "LED command result is uncertain: {status:?}"
                ))),
            };
        }
        if clock.now() >= deadline {
            let cause = sent.err().map(|error| format!(", {error}"));
            return Err(WriteError::Uncertain(format!(
                "no matching answer to the LED command: {status:?}{}",
                cause.unwrap_or_default()
            )));
        }
        clock.sleep(ANSWER_INTERVAL);
    }
}
