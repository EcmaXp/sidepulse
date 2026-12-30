use std::fmt;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use sidepulse_core::MAX_BYTES;

const MAX_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub enum ClientError {
    Unreachable(io::Error),
    Refused(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(_) => formatter
                .write_str("SidePulse daemon unavailable; start it with sidepulse service start"),
            Self::Refused(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for ClientError {}

fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

pub fn set_timeouts(stream: &UnixStream, timeout: Duration) -> io::Result<()> {
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))
}

pub fn read_reply(
    stream: &mut UnixStream,
    timeout: Duration,
    limit: usize,
    ends_with_line: bool,
) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout * 2;
    let mut reply = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let _ = stream.set_read_timeout(Some(left.min(timeout)));
        let count = match stream.read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            count => count?,
        };
        reply.extend_from_slice(&chunk[..count]);
        if reply.len() > limit {
            return Err(io::Error::other("the reply exceeds its size limit"));
        }
        if count == 0 || (ends_with_line && chunk[..count].contains(&b'\n')) {
            return Ok(reply);
        }
    }
}

fn send(request: &str, socket: &Path, timeout: Duration) -> io::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket)?;
    set_timeouts(&stream, timeout)?;
    stream.write_all(request.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    read_reply(&mut stream, timeout, MAX_REPLY_BYTES, false)
}

pub fn submit(
    report: &Value,
    sockets: &[PathBuf],
    timeout: Duration,
) -> Result<Value, ClientError> {
    let request = report.to_string();
    if request.len() > MAX_BYTES {
        return Err(ClientError::Refused(
            "Status message exceeds 65536 bytes".into(),
        ));
    }
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for socket in sockets {
        match send(&request, socket, timeout) {
            Ok(reply) => return accepted(&reply),
            Err(error) if is_absent(&error) => last = error,
            Err(error) => return Err(ClientError::Unreachable(error)),
        }
    }
    Err(ClientError::Unreachable(last))
}

fn accepted(reply: &[u8]) -> Result<Value, ClientError> {
    let reply: Value = serde_json::from_slice(reply)
        .map_err(|_| ClientError::Refused("Invalid daemon response".into()))?;
    if reply["ok"] == true {
        return Ok(reply);
    }
    let reason = reply["error"].as_str().unwrap_or("Report rejected");
    Err(ClientError::Refused(reason.to_owned()))
}
