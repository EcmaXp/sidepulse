use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use nix::fcntl::OFlag;
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};

use super::targets::AgentCommand;
use crate::user_files::new_id;

const MAX_AGE: Duration = Duration::from_secs(60);
const MAX_BYTES: u64 = 64 * 1024;
const OWNER_ONLY: u32 = 0o600;
const OWNER_FOLDER: u32 = 0o700;
const DASHES: [usize; 4] = [8, 13, 18, 23];
const LOGIN_SHELL: [&str; 3] = ["/bin/zsh", "-lc", r#"exec "$0" "$@""#];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    pub command: AgentCommand,
    pub title: String,
    pub created_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resumption {
    pub line: Vec<String>,
    pub script: PathBuf,
}

fn refused(reason: &str) -> io::Error {
    io::Error::other(reason)
}

fn is_request_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if DASHES.contains(&index) {
                byte == b'-'
            } else {
                matches!(byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

fn unix_ms(time: SystemTime) -> u64 {
    let since = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

fn check_folder(folder: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(folder)?;
    let is_ours =
        info.is_dir() && info.uid() == geteuid().as_raw() && info.mode() & 0o777 == OWNER_FOLDER;
    is_ours
        .then_some(())
        .ok_or_else(|| refused("the folder for requests is not safe"))
}

fn new_file(path: &Path, mode: u32, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    let mut file = options.write(true).create_new(true).mode(mode).open(path)?;
    file.set_permissions(Permissions::from_mode(mode))?;
    file.write_all(text.as_bytes())
}

fn is_request_file(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(id, kind)| is_request_id(id) && ["json", "command"].contains(&kind))
}

pub fn clear_old_requests(folder: &Path, now: SystemTime) {
    if check_folder(folder).is_err() {
        return;
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !is_request_file(&entry.file_name()) {
            continue;
        }
        let changed = entry.metadata().and_then(|info| info.modified());
        let is_fresh =
            changed.is_ok_and(|changed| now.duration_since(changed).unwrap_or_default() <= MAX_AGE);
        if !is_fresh {
            let _ = fs::remove_file(entry.path());
        }
    }
}

impl ResumeRequest {
    pub fn new(command: AgentCommand, title: &str, now: SystemTime) -> Self {
        Self {
            command,
            title: title.to_owned(),
            created_ms: unix_ms(now),
        }
    }

    pub fn save(&self, folder: &Path, program: &Path) -> io::Result<Resumption> {
        if !self.command.is_safe() {
            return Err(refused("this session cannot be opened in a terminal"));
        }
        let program = program.to_str().ok_or_else(|| refused("no program"))?;
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(OWNER_FOLDER).create(folder)?;
        check_folder(folder)?;
        clear_old_requests(folder, SystemTime::now());
        let id = new_id()?;
        let words = LOGIN_SHELL.into_iter().chain([program, "resume", &id]);
        let line: Vec<String> = words.map(str::to_owned).collect();
        let quoted = shell_line(&line)?;
        new_file(
            &folder.join(format!("{id}.json")),
            OWNER_ONLY,
            &serde_json::to_string(self)?,
        )?;
        let script = folder.join(format!("{id}.command"));
        new_file(
            &script,
            OWNER_FOLDER,
            &format!("#!/bin/zsh\nexec {quoted}\n"),
        )?;
        Ok(Resumption { line, script })
    }
}

pub fn shell_line(words: &[String]) -> io::Result<String> {
    let words = words.iter().map(String::as_str);
    shlex::try_join(words).map_err(|_| refused("the program has a broken path"))
}

fn open_request(path: &Path) -> io::Result<File> {
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path)?;
    let info = file.metadata()?;
    let is_ours = info.is_file()
        && info.uid() == geteuid().as_raw()
        && info.mode() & 0o7777 == OWNER_ONLY
        && info.nlink() == 1
        && info.len() <= MAX_BYTES;
    if is_ours {
        Ok(file)
    } else {
        Err(refused("the request file is not safe"))
    }
}

pub fn take_request(folder: &Path, id: &str, now: SystemTime) -> io::Result<ResumeRequest> {
    if !is_request_id(id) {
        return Err(refused("this is no request"));
    }
    check_folder(folder)?;
    let path = folder.join(format!("{id}.json"));
    let mut text = String::new();
    let read = open_request(&path)?
        .take(MAX_BYTES)
        .read_to_string(&mut text);
    let _ = fs::remove_file(folder.join(format!("{id}.command")));
    fs::remove_file(&path)?;
    read?;
    let request: ResumeRequest = serde_json::from_str(&text)?;
    let now = unix_ms(now);
    let is_fresh = request.created_ms <= now
        && now - request.created_ms <= u64::try_from(MAX_AGE.as_millis()).unwrap_or(0);
    if !is_fresh {
        return Err(refused("this request is too old: open the session again"));
    }
    if !request.command.is_safe() {
        return Err(refused("this session cannot be opened in a terminal"));
    }
    Ok(request)
}
