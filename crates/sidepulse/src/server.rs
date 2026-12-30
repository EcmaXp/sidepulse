use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use serde_json::{Value, json};
use sidepulse_core::MAX_BYTES;

use crate::endpoint::fallback_dir;
use crate::service::Service;

const MAX_CLIENTS: usize = 4;
const READ_TIMEOUT: Duration = Duration::from_millis(500);
const REQUEST_DEADLINE: Duration = Duration::from_secs(1);
const REPLY_DEADLINE: Duration = Duration::from_millis(500);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(2500);
const RETRY_PAUSE: Duration = Duration::from_millis(50);
const BUSY: &[u8] = br#"{"ok":false,"error":"Daemon is busy; retry shortly"}"#;

#[derive(Default)]
struct Clients {
    count: Mutex<usize>,
    left: Condvar,
}

impl Clients {
    fn enter(self: &Arc<Self>) -> Option<Client> {
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        if *count == MAX_CLIENTS {
            return None;
        }
        *count += 1;
        Some(Client(Arc::clone(self)))
    }

    fn wait_until_gone(&self, timeout: Duration) {
        let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self
            .left
            .wait_timeout_while(count, timeout, |count| *count > 0);
    }
}

struct Client(Arc<Clients>);

impl Drop for Client {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.left.notify_all();
    }
}

struct SocketFile {
    path: PathBuf,
    identity: (u64, u64),
}

impl SocketFile {
    fn of(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            identity: identity(path)?,
        })
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if identity(&self.path).is_ok_and(|identity| identity == self.identity) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct ProgramServer {
    file: Option<SocketFile>,
    stop: UnixStream,
    clients: Arc<Clients>,
    accepting: Option<JoinHandle<()>>,
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if dir != fallback_dir() {
        return Ok(());
    }
    let info = fs::symlink_metadata(dir)?;
    let is_private =
        info.is_dir() && info.uid() == nix::unistd::getuid().as_raw() && info.mode() & 0o077 == 0;
    if is_private {
        Ok(())
    } else {
        Err(io::Error::other("Unsafe program status socket directory"))
    }
}

fn remove_abandoned(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(io::Error::new(
            ErrorKind::AddrInUse,
            "Program status service already running",
        )),
        Err(error) if error.kind() == ErrorKind::ConnectionRefused => fs::remove_file(path),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn identity(path: &Path) -> io::Result<(u64, u64)> {
    fs::metadata(path).map(|info| (info.dev(), info.ino()))
}

impl ProgramServer {
    pub fn start(path: &Path, service: Arc<Service>) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        remove_abandoned(path)?;
        let listener = UnixListener::bind(path)?;
        let file = SocketFile::of(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let (stop, stopped) = UnixStream::pair()?;
        let clients = Arc::new(Clients::default());
        let accepting = thread::Builder::new().name("sidepulse-ipc".into()).spawn({
            let clients = Arc::clone(&clients);
            move || accept_until(&listener, &stopped, &clients, &service)
        })?;
        Ok(Self {
            file: Some(file),
            stop,
            clients,
            accepting: Some(accepting),
        })
    }

    pub fn is_running(&self) -> bool {
        self.accepting
            .as_ref()
            .is_some_and(|accepting| !accepting.is_finished())
    }
}

impl Drop for ProgramServer {
    fn drop(&mut self) {
        let _ = self.stop.write_all(b"x");
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
        drop(self.file.take());
        self.clients.wait_until_gone(DRAIN_TIMEOUT);
    }
}

fn accept_until(
    listener: &UnixListener,
    stopped: &UnixStream,
    clients: &Arc<Clients>,
    service: &Arc<Service>,
) {
    loop {
        let mut ready = [
            PollFd::new(listener.as_fd(), PollFlags::POLLIN),
            PollFd::new(stopped.as_fd(), PollFlags::POLLIN),
        ];
        if poll(&mut ready, PollTimeout::NONE).is_err() {
            thread::sleep(RETRY_PAUSE);
            continue;
        }
        if ready[1].any().unwrap_or(true) {
            return;
        }
        match listener.accept() {
            Ok((stream, _)) => welcome(stream, clients, service),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(_) => thread::sleep(RETRY_PAUSE),
        }
    }
}

fn welcome(mut stream: UnixStream, clients: &Arc<Clients>, service: &Arc<Service>) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let Some(client) = clients.enter() else {
        let _ = stream.set_write_timeout(Some(REPLY_DEADLINE));
        let _ = stream.write_all(BUSY);
        return;
    };
    let service = Arc::clone(service);
    let _ = thread::Builder::new()
        .name("sidepulse-client".into())
        .spawn(move || {
            let _client = client;
            serve(&mut stream, &service);
        });
}

fn serve(stream: &mut UnixStream, service: &Service) {
    let reply = match read_request(stream) {
        Ok(request) => catch_unwind(AssertUnwindSafe(|| service.answer(&request)))
            .unwrap_or_else(|_| refusal("Could not account report")),
        Err(error) => refusal(&error.to_string()),
    };
    let _ = send(stream, reply.to_string().as_bytes());
}

pub(crate) fn refusal(message: &str) -> Value {
    json!({"ok": false, "error": message})
}

fn read_request(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let mut request = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let size = match stream.read(&mut chunk) {
            Ok(0) => return Ok(request),
            Ok(size) => size,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                return Err(io::Error::new(ErrorKind::TimedOut, "timed out"));
            }
            Err(error) => return Err(error),
        };
        if Instant::now() > deadline {
            return Err(io::Error::other("Report deadline exceeded"));
        }
        request.extend_from_slice(&chunk[..size]);
        if request.len() > MAX_BYTES {
            return Err(io::Error::other("Report too large"));
        }
    }
}

fn send(stream: &mut UnixStream, mut reply: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + REPLY_DEADLINE;
    while !reply.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left))?;
        match stream.write(reply) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(size) => reply = &reply[size..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
