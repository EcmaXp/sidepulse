use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::{env, io};

use nix::unistd::{User, getuid};
use sha2::{Digest, Sha256};

const MAX_PATH_BYTES: usize = 96;

pub fn fallback_dir() -> PathBuf {
    PathBuf::from(format!("/tmp/sidepulse-status-{}", getuid()))
}

pub fn socket_in(state_dir: &Path) -> PathBuf {
    let path = state_dir.join("program-status.sock");
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.len() <= MAX_PATH_BYTES {
        return path;
    }
    let digest: String = Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fallback_dir().join(format!("{digest}.sock"))
}

pub fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    absolute
        .ancestors()
        .find_map(|existing| {
            let real = existing.canonicalize().ok()?;
            let missing = absolute.strip_prefix(existing).ok()?;
            Some(real.components().chain(missing.components()).collect())
        })
        .unwrap_or(absolute.clone())
}

fn live_state_homes() -> Vec<PathBuf> {
    let account_home = User::from_uid(getuid())
        .ok()
        .flatten()
        .map(|user| user.dir.join(".local/state"));
    let home = env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"));
    let state_home = env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    [account_home, home, state_home]
        .into_iter()
        .flatten()
        .collect()
}

fn is_same_name(left: &Path, right: &Path) -> bool {
    left.as_os_str().eq_ignore_ascii_case(right.as_os_str())
}

pub fn is_live_socket(path: &Path) -> bool {
    let path = resolved(path);
    let is_fallback = path
        .parent()
        .is_some_and(|dir| is_same_name(dir, &resolved(&fallback_dir())));
    is_fallback
        || live_state_homes()
            .iter()
            .map(|home| home.join("sidepulse/agent-monitor/program-status.sock"))
            .any(|live| is_same_name(&resolved(&live), &path))
}

pub fn answering_service() -> Option<PathBuf> {
    first_answering(
        live_state_homes()
            .iter()
            .map(|home| socket_in(&home.join("sidepulse/agent-monitor"))),
    )
}

pub fn first_answering(sockets: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    sockets
        .into_iter()
        .find(|socket| UnixStream::connect(socket).is_ok())
}

pub fn check_observer_socket(path: &Path) -> io::Result<()> {
    let refuse = |reason: &str| Err(io::Error::other(format!("{}: {reason}", path.display())));
    if path.components().any(|part| part == Component::ParentDir) {
        return refuse("name the socket without ..");
    }
    if path.is_symlink() {
        return refuse("a link cannot be the socket");
    }
    if is_live_socket(path) {
        return refuse("this socket belongs to the real service, name another one");
    }
    Ok(())
}
