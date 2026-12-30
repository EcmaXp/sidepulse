use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

const FOLDER: &str = "Library/Application Support/Claude/claude-code-sessions";
const MAX_BYTES: u64 = 1024 * 1024;

fn is_desktop_id(id: &str) -> bool {
    let rest = id.strip_prefix("local_").unwrap_or_default();
    (1..=64).contains(&rest.len())
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn desktop_id(path: &Path, session: &str) -> Option<String> {
    let name = path.file_stem()?.to_str()?;
    let is_small = path.metadata().ok()?.len() <= MAX_BYTES;
    if !is_desktop_id(name) || path.extension()? != "json" || !is_small {
        return None;
    }
    let row: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let is_this = row["sessionId"] == name && row["cliSessionId"] == session;
    is_this.then(|| name.to_owned())
}

pub fn claude_desktop_session(home: &Path, session: &str) -> Option<String> {
    let inside = |folder: &Path| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect::<Vec<_>>()
    };
    let ids: BTreeSet<String> = inside(&home.join(FOLDER))
        .iter()
        .flat_map(|account| inside(account))
        .flat_map(|project| inside(&project))
        .filter_map(|path| desktop_id(&path, session))
        .collect();
    ids.first().filter(|_| ids.len() == 1).cloned()
}
