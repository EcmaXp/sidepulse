use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::client::{read_reply, set_timeouts};
use crate::endpoint::resolved;

const TIMEOUT: Duration = Duration::from_millis(200);
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn pane(endpoint: &Path, pane_id: &str) -> io::Result<Value> {
    let request = json!({"id": "sidepulse", "method": "pane.get", "params": {"pane_id": pane_id}});
    let mut stream = UnixStream::connect(endpoint)?;
    set_timeouts(&stream, TIMEOUT)?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let reply = read_reply(&mut stream, TIMEOUT, MAX_REPLY_BYTES, true)?;
    let line = reply.split(|byte| *byte == b'\n').next();
    Ok(serde_json::from_slice(line.unwrap_or_default())?)
}

pub fn current_pane_scope(env: &HashMap<String, String>) -> io::Result<Option<String>> {
    let named = |name: &str| env.get(name).filter(|value| !value.is_empty());
    let (Some(endpoint), Some(pane_id)) = (named("HERDR_SOCKET_PATH"), named("HERDR_PANE_ID"))
    else {
        return Ok(None);
    };
    let endpoint = Path::new(endpoint);
    let reply = pane(endpoint, pane_id)?;
    let terminal_id = reply["result"]["pane"]["terminal_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| io::Error::other("Herdr pane has no terminal ID"))?;
    let server = digest(resolved(endpoint).as_os_str().as_encoded_bytes());
    Ok(Some(format!(
        "herdr-{server}-{}",
        digest(terminal_id.as_bytes())
    )))
}
