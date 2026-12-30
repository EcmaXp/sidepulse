use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

pub const STATE: &str = "sidepulse/agent-monitor";
const CLIENT_LIMIT: Duration = Duration::from_secs(10);
const MAX_FOLDER_LENGTH: usize = 42;

pub fn socket_in(home: &Path) -> PathBuf {
    let state = home.join(STATE);
    fs::create_dir_all(&state).unwrap();
    state.join("program-status.sock")
}

pub fn short_home() -> TempDir {
    let folders = [
        std::env::temp_dir(),
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        PathBuf::from("/tmp"),
    ];
    let folder = folders
        .iter()
        .find(|folder| folder.is_dir() && folder.as_os_str().len() <= MAX_FOLDER_LENGTH)
        .unwrap();
    tempfile::Builder::new()
        .prefix("h")
        .tempdir_in(folder)
        .unwrap()
}

fn accepted(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + CLIENT_LIMIT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                return stream;
            }
            Err(error) => assert!(Instant::now() < deadline, "no client: {error}"),
        }
        thread::sleep(Duration::from_millis(5));
    }
}

pub fn one_answer(socket: &Path, answer: &'static str) -> JoinHandle<Value> {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        let mut stream = accepted(&listener);
        let mut request = Vec::new();
        if answer.ends_with('\n') {
            let mut byte = [0];
            while byte != *b"\n" && stream.read(&mut byte).unwrap() > 0 {
                request.extend(byte);
            }
        } else {
            stream.read_to_end(&mut request).unwrap();
        }
        stream.write_all(answer.as_bytes()).unwrap();
        serde_json::from_slice(&request).unwrap()
    })
}

#[expect(clippy::disallowed_methods)]
pub fn sidepulse(home: &Path, arguments: &[&str], env: &[(&str, &str)], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sidepulse"))
        .args(arguments)
        .env_clear()
        .env("HOME", home)
        .env("XDG_STATE_HOME", home)
        .envs(env.iter().copied())
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}
