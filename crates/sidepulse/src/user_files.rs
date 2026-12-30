use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process;

use crate::endpoint::{account_home, socket_in};

const FOLDER: &str = "sidepulse/agent-monitor";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserFiles {
    state: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    plugins: PathBuf,
    home: PathBuf,
}

impl UserFiles {
    pub fn find(variable: impl Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let named = |name: &str| variable(name).filter(|value| !value.is_empty());
        let home = named("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set"))?;
        let folder = |name: &str, default: &str| {
            named(name).map_or_else(
                || home.join(default),
                |path| expanded(Path::new(&path), &home),
            )
        };
        Ok(Self {
            state: folder("XDG_STATE_HOME", ".local/state").join(FOLDER),
            config: folder("XDG_CONFIG_HOME", ".config").join(FOLDER),
            cache: home.join(".cache/sidepulse"),
            plugins: folder("XDG_CONFIG_HOME", ".config").join("opencode/plugins"),
            home,
        })
    }

    pub fn of_this_user() -> io::Result<Self> {
        Self::find(|name| {
            let value = env::var_os(name);
            let is_home = |home: &OsString| Path::new(home).is_absolute();
            if name == "HOME" && !value.as_ref().is_some_and(is_home) {
                return account_home().map(PathBuf::into_os_string);
            }
            value
        })
    }

    pub fn socket(&self) -> PathBuf {
        socket_in(&self.state)
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn sockets(&self) -> Vec<PathBuf> {
        let default = socket_in(&self.home.join(".local/state").join(FOLDER));
        let mut sockets = vec![self.socket(), default];
        sockets.dedup();
        sockets
    }

    pub fn event_sockets(&self) -> Vec<PathBuf> {
        let default = self.home.join(".local/state").join(FOLDER);
        let mut sockets = vec![self.state.join("events.sock"), default.join("events.sock")];
        sockets.dedup();
        sockets
    }

    pub fn resume_requests(&self) -> PathBuf {
        self.state.join("resume")
    }

    pub fn hook_log(&self, provider: &str) -> PathBuf {
        self.state.join(format!("{provider}.jsonl"))
    }

    pub fn audit(&self) -> PathBuf {
        self.state.join("event-status.jsonl")
    }

    pub fn opencode_plugin(&self) -> PathBuf {
        self.plugins.join("sidepulse.ts")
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
            let draft = self.config.join(format!(".publisher-id.{}", process::id()));
            fs::write(&draft, new_id()?)?;
            let linked = fs::hard_link(&draft, &path);
            fs::remove_file(&draft)?;
            if let Err(error) = linked
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
        }
        let id = fs::read_to_string(&path)?.trim().to_owned();
        if !is_id(&id) {
            return Err(io::Error::other(format!("{} holds no ID", path.display())));
        }
        Ok(id)
    }
}

pub fn expanded(path: &Path, home: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) if rest.as_os_str().is_empty() => home.to_path_buf(),
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

fn is_id(text: &str) -> bool {
    let digits = text.bytes().filter(u8::is_ascii_hexdigit).count();
    let dashes = text.bytes().filter(|byte| *byte == b'-').count();
    digits == 32 && dashes + digits == text.len()
}

pub fn new_id() -> io::Result<String> {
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
