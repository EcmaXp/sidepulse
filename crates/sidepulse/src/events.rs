use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const MAX_BYTES: u64 = 1024 * 1024;
const CLIENT_LIMIT: Duration = Duration::from_secs(2);
const ANSWER_LIMIT: Duration = Duration::from_millis(500);
const PAUSE_AFTER_ERROR: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiCommand {
    OpenSettings,
    OpenMenu,
}

impl UiCommand {
    fn name(self) -> &'static str {
        match self {
            Self::OpenSettings => "open-settings",
            Self::OpenMenu => "open-menu",
        }
    }

    fn from_message(message: &Value) -> Option<Self> {
        [Self::OpenSettings, Self::OpenMenu]
            .into_iter()
            .find(|command| message["command"] == command.name())
    }
}

pub struct EventServer {
    path: PathBuf,
    identity: (u64, u64),
}

fn identity_of(path: &Path) -> io::Result<(u64, u64)> {
    let info = fs::symlink_metadata(path)?;
    Ok((info.dev(), info.ino()))
}

fn answer(mut stream: UnixStream, handle: &impl Fn(UiCommand)) -> io::Result<()> {
    stream.set_read_timeout(Some(CLIENT_LIMIT))?;
    stream.set_write_timeout(Some(CLIENT_LIMIT))?;
    let mut message = Vec::new();
    (&stream).take(MAX_BYTES + 1).read_to_end(&mut message)?;
    if message.len() as u64 > MAX_BYTES {
        return Ok(());
    }
    let message = serde_json::from_slice(&message)?;
    if let Some(command) = UiCommand::from_message(&message) {
        handle(command);
        stream.write_all(b"ok")?;
    }
    Ok(())
}

impl EventServer {
    pub fn start(path: &Path, handle: impl Fn(UiCommand) + Send + 'static) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        match fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(path)?;
        let identity = identity_of(path)?;
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => drop(answer(stream, &handle)),
                    Err(_) => thread::sleep(PAUSE_AFTER_ERROR),
                }
            }
        });
        Ok(Self {
            path: path.to_path_buf(),
            identity,
        })
    }
}

impl Drop for EventServer {
    fn drop(&mut self) {
        if identity_of(&self.path).is_ok_and(|identity| identity == self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn ask(socket: &Path, command: UiCommand) -> io::Result<bool> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(ANSWER_LIMIT))?;
    stream.set_read_timeout(Some(ANSWER_LIMIT))?;
    stream.write_all(json!({"command": command.name()}).to_string().as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut answer = [0; 2];
    stream.read_exact(&mut answer)?;
    Ok(answer == *b"ok")
}

pub fn request_ui(sockets: &[PathBuf], command: UiCommand) -> bool {
    let mut sockets = sockets.iter();
    sockets.any(|socket| ask(socket, command).unwrap_or(false))
}
