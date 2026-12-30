use std::io;
use std::time::Duration;

use crate::transport::{Clock, WriteError};

pub const CONTROL_BLOCKS: usize = 19;
pub const BLOCK_BYTES: usize = 512;

const STATUS_BLOCK: usize = 18;
const START: [u8; 6] = [16, 16, 1, 2, 3, 4];
const STOP: [u8; 6] = [17, 17, 4, 3, 2, 1];
const FILE_NAME: &[u8] = b"LEDS.LED";
const ENVELOPE_START: usize = 256;
const ENVELOPE: &[u8] = b"<!--READ2ME1:";
const VALIDATING: u8 = 2;
const DONE: u8 = 3;
const LAST_STATE: u8 = 4;
const LAST_ERROR: u8 = 8;
const LAST_TARGET: u8 = 3;
const RETRIES: usize = 1;
const STATUS_RETRIES: usize = 10;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const FINISH_INTERVAL: Duration = Duration::from_millis(20);
const PROBE_LIMIT: Duration = Duration::from_secs(1);
const ANSWER_LIMIT: Duration = Duration::from_secs(2);
const FINISH_LIMIT: Duration = Duration::from_secs(5);

pub trait ControlFile {
    fn read_block(&mut self, block: usize) -> io::Result<Vec<u8>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Status {
    state: u8,
    error: u8,
    target: u8,
    transfer_id: u32,
    total: u32,
    received: u32,
    symbols: u32,
    capacity: u32,
    payload_crc: u16,
    read_requests: u32,
}

impl Status {
    fn is_for(&self, transfer_id: u32, total: u32) -> bool {
        self.transfer_id == transfer_id && self.total == total && self.target == 0
    }
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xffff, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            let shifted = crc << 1;
            if crc & 0x8000 == 0 {
                shifted
            } else {
                shifted ^ 0x1021
            }
        })
    })
}

fn frame(transfer_id: u32, program: &[u8]) -> Vec<u8> {
    let total = (program.len() as u32).to_be_bytes();
    let mut packet = vec![1];
    packet.extend(transfer_id.to_be_bytes());
    packet.push(FILE_NAME.len() as u8);
    packet.extend(FILE_NAME);
    packet.extend(total);
    packet.extend(0_u32.to_be_bytes());
    packet.extend((program.len() as u16).to_be_bytes());
    packet.extend(program);
    packet.extend(crc16(&packet).to_be_bytes());
    let nibbles = packet.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    START.into_iter().chain(nibbles).chain(STOP).collect()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn decode_status(block: &[u8]) -> Result<Status, String> {
    let start = ENVELOPE_START + ENVELOPE.len();
    let is_envelope = block.len() == BLOCK_BYTES
        && block[ENVELOPE_START..].starts_with(ENVELOPE)
        && block[start + 128..].starts_with(b"-->\n");
    if !is_envelope {
        return Err("invalid setup.html status envelope".into());
    }
    let data: Vec<u8> = block[start..start + 128]
        .chunks(2)
        .map(|pair| Some(hex_digit(pair[0])? << 4 | hex_digit(pair[1])?))
        .collect::<Option<_>>()
        .ok_or("invalid setup.html status hex")?;
    if !data.starts_with(b"READ2ME1") || data[8] != 1 {
        return Err("not a READ2ME v1 response".into());
    }
    let short = |at: usize| u16::from_be_bytes([data[at], data[at + 1]]);
    let long = |at: usize| u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    if crc16(&data[..62]) != short(62) {
        return Err("torn status response".into());
    }
    if data[9] > LAST_STATE || data[10] > LAST_ERROR || data[11] > LAST_TARGET {
        return Err("unknown status state, error, or target".into());
    }
    if data[58] == 1 && (data[59] > 1 || data[60] > 1) {
        return Err("invalid storage mode".into());
    }
    Ok(Status {
        state: data[9],
        error: data[10],
        target: data[11],
        transfer_id: long(12),
        total: long(16),
        received: long(20),
        symbols: long(32),
        capacity: long(40),
        payload_crc: short(44),
        read_requests: long(50),
    })
}

struct Channel<'a> {
    file: &'a mut dyn ControlFile,
    clock: &'a mut dyn Clock,
}

impl Channel<'_> {
    fn read_status(&mut self) -> Result<Result<Status, String>, String> {
        let block = self.file.read_block(STATUS_BLOCK);
        let block = block.map_err(|error| error.to_string())?;
        Ok(decode_status(&block))
    }

    fn status(&mut self) -> Result<Status, String> {
        for _ in 0..STATUS_RETRIES {
            if let Ok(status) = self.read_status()? {
                return Ok(status);
            }
            self.clock.sleep(POLL_INTERVAL);
        }
        self.read_status()?
    }

    fn send(&mut self, symbols: &[u8]) -> Result<(), String> {
        for symbol in symbols {
            self.file
                .read_block(usize::from(*symbol))
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn status_until(
        &mut self,
        limit: Duration,
        mut is_reached: impl FnMut(&Status) -> bool,
    ) -> Result<(Status, bool), String> {
        let deadline = self.clock.now() + limit;
        loop {
            let status = self.status()?;
            if is_reached(&status) {
                return Ok((status, true));
            }
            if self.clock.now() >= deadline {
                return Ok((status, false));
            }
            self.clock.sleep(POLL_INTERVAL);
        }
    }

    fn probe(&mut self) -> Result<(), String> {
        let before = self.status()?;
        let mut symbols = START.to_vec();
        symbols.push(16);
        self.send(&symbols)?;
        let expected = symbols.len() as u32;
        let seen = |status: &Status| status.symbols.wrapping_sub(before.symbols);
        let (after, is_reached) = self.status_until(PROBE_LIMIT, |status| {
            let is_fresh = status.read_requests != before.read_requests;
            seen(status) > expected || (seen(status) == expected && is_fresh)
        })?;
        if seen(&after) > expected {
            return Err("another reader interferes with the control file".into());
        }
        if !is_reached {
            return Err("reads of the control file do not reach the device".into());
        }
        Ok(())
    }

    fn upload(&mut self, program: &[u8], transfer_id: u32) -> Result<(), String> {
        let total = program.len() as u32;
        let symbols = frame(transfer_id, program);
        let is_received =
            |status: &Status| status.is_for(transfer_id, total) && status.received >= total;
        let mut acknowledged = None;
        for _ in 0..=RETRIES {
            self.send(&symbols)?;
            let (status, is_reached) = self.status_until(ANSWER_LIMIT, is_received)?;
            if is_reached {
                acknowledged = Some(status);
                break;
            }
        }
        let Some(mut status) = acknowledged else {
            return Err("the program was not acknowledged".into());
        };
        let deadline = self.clock.now() + FINISH_LIMIT;
        while status.state == VALIDATING && self.clock.now() < deadline {
            self.clock.sleep(FINISH_INTERVAL);
            status = self.status()?;
        }
        let is_done = status.is_for(transfer_id, total)
            && status.received == total
            && status.state == DONE
            && status.error == 0;
        if !is_done {
            return Err(format!("upload did not finish successfully: {status:?}"));
        }
        if status.payload_crc != crc16(program) {
            return Err("received payload checksum differs".into());
        }
        Ok(())
    }
}

pub fn write_program(
    file: &mut dyn ControlFile,
    program: &[u8],
    clock: &mut dyn Clock,
    random_id: &mut dyn FnMut() -> u32,
) -> Result<(), WriteError> {
    let refuse = |reason: String| WriteError::Refused(reason);
    let mut channel = Channel { file, clock };
    let before = channel.status().map_err(refuse)?;
    if before.state == VALIDATING {
        return Err(refuse("device is busy validating another transfer".into()));
    }
    let is_fitting =
        (1..=BLOCK_BYTES).contains(&program.len()) && program.len() as u32 <= before.capacity;
    if !is_fitting {
        return Err(refuse(
            "payload exceeds receiver capacity or is empty".into(),
        ));
    }
    channel.probe().map_err(refuse)?;
    let transfer_id = loop {
        let id = random_id();
        if id != 0 && id != before.transfer_id {
            break id;
        }
    };
    channel
        .upload(program, transfer_id)
        .map_err(WriteError::Uncertain)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_status_block_is_read_as_in_python() {
        let recorded = include_str!("../resources/parity/python-pro-statuses.json");
        let cases: Vec<Value> = serde_json::from_str(recorded).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let mut block = vec![0; ENVELOPE_START];
            block.extend(case["block"].as_str().unwrap().bytes());
            block.resize(case["length"].as_u64().unwrap() as usize, 0);
            let status = decode_status(&block).ok().map(|status| {
                json!([
                    status.state,
                    status.error,
                    status.target,
                    status.transfer_id,
                    status.total,
                    status.received,
                    status.symbols,
                    status.capacity,
                    status.payload_crc,
                    status.read_requests,
                ])
            });
            assert_eq!(case["status"], status.unwrap_or(Value::Null), "{case}");
        }
    }
}
