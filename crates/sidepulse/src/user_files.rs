use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;

use crate::endpoint::socket_in;

const FOLDER: &str = "sidepulse/agent-monitor";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserFiles {
    state: PathBuf,
    config: PathBuf,
    cache: PathBuf,
}

impl UserFiles {
    pub fn find(variable: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let named = |name: &str| variable(name).filter(|value| !value.is_empty());
        let home = named("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set"))?;
        let folder = |name: &str, default: &str| {
            named(name).map_or_else(|| home.join(default), PathBuf::from)
        };
        Ok(Self {
            state: folder("XDG_STATE_HOME", ".local/state").join(FOLDER),
            config: folder("XDG_CONFIG_HOME", ".config").join(FOLDER),
            cache: home.join(".cache/sidepulse"),
        })
    }

    pub fn socket(&self) -> PathBuf {
        socket_in(&self.state)
    }

    pub fn service_lock(&self) -> PathBuf {
        self.state.join("rust-service.lock")
    }

    pub fn sleep_marker(&self) -> PathBuf {
        self.state.join("rust-disablesleep")
    }

    pub fn history(&self) -> PathBuf {
        self.state.join("status-history.jsonl")
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings.json")
    }

    pub fn device_locks(&self) -> PathBuf {
        self.cache.join("device-locks")
    }

    pub fn publisher(&self) -> io::Result<String> {
        let path = self.config.join("publisher-id");
        if !path.exists() {
            fs::create_dir_all(&self.config)?;
            let created = OpenOptions::new().write(true).create_new(true).open(&path);
            match created {
                Ok(mut file) => file.write_all(new_id()?.as_bytes())?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let id = fs::read_to_string(&path)?.trim().to_owned();
        if id.is_empty() {
            return Err(io::Error::other(format!("{} is empty", path.display())));
        }
        Ok(id)
    }
}

fn new_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok([
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ]
    .join("-"))
}
