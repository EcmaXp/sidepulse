use std::collections::HashMap;
use std::ffi::c_void;

use objc2_io_kit::{IOConnectCallStructMethod, IOServiceClose, IOServiceOpen, io_connect_t};
use sidepulse_device::temperature;

use super::registry;
use crate::runtime::Temperatures;

const CPU_KEYS: [[u8; 4]; 3] = [*b"TCMz", *b"TC0D", *b"TCAD"];
const CASE_KEYS: [[u8; 4]; 1] = [*b"Ts0P"];
const HANDLE_EVENT: u32 = 2;
const READ_BYTES: u8 = 5;
const READ_KEY_INFO: u8 = 9;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KeyInfo {
    size: u32,
    data_type: u32,
    attributes: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KeyData {
    key: u32,
    reserved: [u8; 24],
    info: KeyInfo,
    result: u8,
    status: u8,
    command: u8,
    value: u32,
    bytes: [u8; 32],
}

const _: () = assert!(size_of::<KeyData>() == 80);

struct Connection(io_connect_t);

impl Drop for Connection {
    fn drop(&mut self) {
        IOServiceClose(self.0);
    }
}

impl Connection {
    #[expect(deprecated)]
    fn open() -> Option<Self> {
        let service = registry::service(c"AppleSMC")?;
        let mut connection = 0;
        let error =
            unsafe { IOServiceOpen(service.0, libc::mach_task_self(), 0, &raw mut connection) };
        (error == 0).then_some(Self(connection))
    }

    fn call(&self, request: &KeyData) -> Option<KeyData> {
        let mut response = KeyData::default();
        let mut size = size_of::<KeyData>();
        let error = unsafe {
            IOConnectCallStructMethod(
                self.0,
                HANDLE_EVENT,
                (&raw const *request).cast::<c_void>(),
                size_of::<KeyData>(),
                (&raw mut response).cast::<c_void>(),
                &raw mut size,
            )
        };
        let is_answered = error == 0 && response.result == 0 && size == size_of::<KeyData>();
        is_answered.then_some(response)
    }

    fn info(&self, key: [u8; 4]) -> Option<KeyInfo> {
        let request = KeyData {
            key: u32::from_be_bytes(key),
            command: READ_KEY_INFO,
            ..KeyData::default()
        };
        let info = self.call(&request)?.info;
        matches!(info.size, 2 | 4).then_some(info)
    }

    fn temperature(&self, key: [u8; 4], info: KeyInfo) -> Option<f64> {
        let request = KeyData {
            key: u32::from_be_bytes(key),
            info: KeyInfo {
                size: info.size,
                ..KeyInfo::default()
            },
            command: READ_BYTES,
            ..KeyData::default()
        };
        let response = self.call(&request)?;
        let data = response.bytes.get(..info.size as usize)?;
        temperature::decode(info.data_type.to_be_bytes(), data)
    }
}

#[derive(Default)]
pub struct Thermometer {
    is_opened: bool,
    connection: Option<Connection>,
    infos: HashMap<[u8; 4], KeyInfo>,
    cpu: Option<[u8; 4]>,
    case: Option<[u8; 4]>,
}

impl Thermometer {
    pub fn read(&mut self) -> Temperatures {
        if !self.is_opened {
            self.is_opened = true;
            self.connection = Connection::open();
            self.cpu = self.first_answer(&CPU_KEYS);
            self.case = self.first_answer(&CASE_KEYS);
        }
        Temperatures {
            cpu: self.cpu.and_then(|key| self.value(key)),
            case: self.case.and_then(|key| self.value(key)),
        }
    }

    fn first_answer(&mut self, keys: &[[u8; 4]]) -> Option<[u8; 4]> {
        for key in keys {
            if let Some(info) = self.connection.as_ref()?.info(*key) {
                self.infos.insert(*key, info);
                if self.value(*key).is_some() {
                    return Some(*key);
                }
            }
        }
        None
    }

    fn value(&self, key: [u8; 4]) -> Option<f64> {
        let info = self.infos.get(&key)?;
        self.connection.as_ref()?.temperature(key, *info)
    }
}
