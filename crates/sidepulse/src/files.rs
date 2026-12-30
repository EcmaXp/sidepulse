use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use nix::unistd::fsync;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::awake::Marker;
use crate::devices::FileError;
use crate::endpoint::resolved;
use crate::log::say;
use crate::outputs::SettingsStore;
use crate::runtime::Journal;
use crate::settings::{DeviceSetting, Settings};

const LOCK_LIMIT: Duration = Duration::from_secs(2);
const LOCK_INTERVAL: Duration = Duration::from_millis(20);
const HISTORY_CAP_BYTES: u64 = 128 * 1024 * 1024;
const HISTORY_KEEP_BYTES: u64 = 64 * 1024 * 1024;

fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

pub fn lock_exclusively(path: &Path) -> io::Result<File> {
    if let Some(folder) = path.parent() {
        create_private_dir(folder)?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!("{} is locked by another service", path.display()),
        )),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub struct MarkerFile {
    file: File,
}

impl MarkerFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = lock_exclusively(path)?;
        if let Some(folder) = path.parent() {
            sync_dir(folder)?;
        }
        Ok(Self { file })
    }

    fn write(&mut self, text: &str) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(text.as_bytes())?;
        self.file.sync_all()
    }
}

impl Marker for MarkerFile {
    fn is_set(&mut self) -> bool {
        self.file
            .metadata()
            .is_ok_and(|metadata| metadata.len() > 0)
    }

    fn set(&mut self) -> Result<(), String> {
        if self.is_set() {
            return Ok(());
        }
        self.write("disablesleep\n").map_err(|error| {
            let _ = self.file.set_len(0);
            error.to_string()
        })
    }

    fn clear(&mut self) -> Result<(), String> {
        self.write("").map_err(|error| error.to_string())
    }
}

pub struct JournalFile {
    path: PathBuf,
    cap_bytes: u64,
    keep_bytes: u64,
}

impl JournalFile {
    pub fn new(path: PathBuf) -> Self {
        Self::with_limits(path, HISTORY_CAP_BYTES, HISTORY_KEEP_BYTES)
    }

    pub fn with_limits(path: PathBuf, cap_bytes: u64, keep_bytes: u64) -> Self {
        Self {
            path,
            cap_bytes,
            keep_bytes,
        }
    }

    fn append(&self, row: &Value) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(format!("{row}\n").as_bytes())?;
        if file.metadata()?.len() > self.cap_bytes {
            self.trim()?;
        }
        Ok(())
    }

    fn trim(&self) -> io::Result<()> {
        let mut newest = BufReader::new(File::open(&self.path)?);
        newest.seek(SeekFrom::End(-i64::try_from(self.keep_bytes).unwrap_or(0)))?;
        newest.read_until(b'\n', &mut Vec::new())?;
        let trimmed = self.path.with_added_extension("trim");
        io::copy(&mut newest, &mut File::create(&trimmed)?)?;
        fs::rename(trimmed, &self.path)
    }
}

impl Journal for JournalFile {
    fn record(&mut self, row: &Value) -> Result<(), String> {
        self.append(row).map_err(|error| error.to_string())
    }

    fn log(&mut self, line: &str) {
        say(line);
    }
}

pub fn lock_device(locks: &Path, root: &Path) -> io::Result<File> {
    create_private_dir(locks)?;
    let digest = Sha256::digest(resolved(root).as_os_str().as_encoded_bytes());
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(locks.join(name))?;
    let deadline = Instant::now() + LOCK_LIMIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another program uses the device",
                ));
            }
            Err(TryLockError::WouldBlock) => thread::sleep(LOCK_INTERVAL),
        }
    }
}

pub fn write_synced(target: &Path, text: &str) -> Result<(), FileError> {
    let folder = target
        .parent()
        .filter(|folder| folder.is_dir())
        .ok_or_else(|| FileError::Failed(io::Error::other("the device is not mounted")))?;
    let is_new = !target.exists();
    let mut file = File::create(target).map_err(|error| match error.kind() {
        io::ErrorKind::ReadOnlyFilesystem | io::ErrorKind::PermissionDenied => FileError::Denied,
        _ => FileError::Failed(error),
    })?;
    file.write_all(text.as_bytes()).map_err(FileError::Failed)?;
    let _ = fsync(&file);
    if is_new && let Ok(folder) = File::open(folder) {
        let _ = fsync(&folder);
    }
    Ok(())
}

fn merged_devices(known: &Value, devices: &[DeviceSetting]) -> Value {
    let known = known.as_array().map(Vec::as_slice).unwrap_or_default();
    let named = |id: &str| known.iter().find(|entry| entry["id"] == id);
    devices
        .iter()
        .map(|device| {
            let mut entry = named(&device.id).cloned().unwrap_or_default();
            if let Value::Object(fields) = device.to_json() {
                for (name, value) in fields {
                    entry[name] = value;
                }
            }
            entry
        })
        .collect()
}

pub struct SettingsFile {
    path: PathBuf,
    last_good: Mutex<Arc<Settings>>,
    writing: Mutex<()>,
}

impl SettingsFile {
    pub fn new(path: PathBuf) -> Self {
        let defaults = Settings::parse(&Value::Null, &path.with_file_name("animations"));
        Self {
            path,
            last_good: Mutex::new(Arc::new(defaults)),
            writing: Mutex::default(),
        }
    }

    pub fn document(&self) -> Option<Value> {
        self.read().ok().map(Value::Object)
    }

    pub fn parsed(&self, document: &Value) -> Settings {
        Settings::parse(document, &self.path.with_file_name("animations"))
    }

    pub fn change(&self, change: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.read()?;
        let mut document = before.clone();
        change(&mut document);
        let exists = self.path.exists();
        if exists && document == before {
            return Ok(());
        }
        if !exists {
            if let Some(folder) = self.path.parent() {
                fs::create_dir_all(folder)?;
            }
            File::create_new(&self.path)?;
        }
        self.save(&document)
    }

    pub fn change_devices(
        &self,
        change: impl FnOnce(&Settings) -> Option<Vec<DeviceSetting>>,
    ) -> io::Result<()> {
        self.change(|document| {
            let settings = self.parsed(&Value::Object(document.clone()));
            if let Some(devices) = change(&settings) {
                let known = document.remove("devices").unwrap_or_default();
                document.insert("devices".into(), merged_devices(&known, &devices));
            }
        })
    }

    fn read(&self) -> io::Result<Map<String, Value>> {
        let mut text = String::new();
        match File::open(&self.path) {
            Ok(mut file) => file.read_to_string(&mut text)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(error) => return Err(error),
        };
        Ok(serde_json::from_str(&text)?)
    }

    fn save(&self, document: &Map<String, Value>) -> io::Result<()> {
        let target = self.path.canonicalize()?;
        let mut text = serde_json::to_string_pretty(document)?;
        text.push('\n');
        let folder = target.parent().ok_or(io::ErrorKind::NotFound)?;
        let draft = folder.join(format!(".settings.{}.tmp", std::process::id()));
        let written = (|| {
            let mut file = File::create(&draft)?;
            file.set_permissions(fs::metadata(&target)?.permissions())?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&draft, &target)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&draft);
        }
        written
    }
}

impl SettingsStore for SettingsFile {
    fn load(&self) -> Arc<Settings> {
        let document = self.read();
        let mut last_good = self
            .last_good
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Ok(document) = document {
            let animations = self.path.with_file_name("animations");
            *last_good = Arc::new(Settings::parse(&Value::Object(document), &animations));
        }
        Arc::clone(&last_good)
    }

    fn save_devices(&self, devices: &[DeviceSetting]) -> Result<(), String> {
        self.change_devices(|_| Some(devices.to_vec()))
            .map_err(|error| error.to_string())
    }
}
