use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use rusqlite::{Connection, OpenFlags, params};
use sidepulse_core::PendingApproval;

static DECISION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"op=ExecApproval \{ id: "([^"\n]+)", turn_id: Some\("([^"\n]+)"\), decision: (approved|approved_for_session|approved_with_amendment|denied|abort) \}"#,
    )
    .expect("a fixed pattern")
});

pub const QUERY: &str = "SELECT ts, ts_nanos, feedback_log_body FROM logs \
    WHERE thread_id = ?1 AND ts >= ?2 AND target = 'codex_core::session::handlers' \
    AND feedback_log_body LIKE '%op=ExecApproval {%' \
    ORDER BY ts DESC, ts_nanos DESC, id DESC LIMIT 256";

fn newest_log(home: &Path) -> Option<PathBuf> {
    fs::read_dir(home)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("logs_") && name.ends_with(".sqlite")
        })
        .map(|entry| entry.path())
        .max_by_key(|path| fs::metadata(path).and_then(|info| info.modified()).ok())
}

fn decision(log: &Connection, pending: &PendingApproval) -> rusqlite::Result<Option<bool>> {
    let mut query = log.prepare(QUERY)?;
    let since = i64::try_from(pending.updated_at / 1000).unwrap_or(i64::MAX);
    let mut rows = query.query(params![pending.session, since])?;
    while let Some(row) = rows.next()? {
        let seconds: i64 = row.get(0)?;
        let nanos: i64 = row.get(1)?;
        let body: Option<String> = row.get(2)?;
        let logged_at = seconds
            .saturating_mul(1000)
            .saturating_add(nanos / 1_000_000);
        let body = body.unwrap_or_default();
        let Some(found) = DECISION.captures(&body) else {
            continue;
        };
        let is_this_call = found[1] == pending.call && found[2] == pending.turn;
        if is_this_call && u64::try_from(logged_at).is_ok_and(|at| at >= pending.updated_at) {
            return Ok(Some(found[3].starts_with("approved")));
        }
    }
    Ok(None)
}

fn is_open_in_codex(log: &Path) -> bool {
    let mut shared_memory = log.as_os_str().to_owned();
    shared_memory.push("-shm");
    Path::new(&shared_memory).exists()
}

pub fn decisions(home: &Path, pending: &[PendingApproval]) -> Vec<(PendingApproval, bool)> {
    if pending.is_empty() {
        return Vec::new();
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Some(log) = newest_log(home)
        .filter(|path| is_open_in_codex(path))
        .and_then(|path| Connection::open_with_flags(path, flags).ok())
    else {
        return Vec::new();
    };
    if log.busy_timeout(Duration::from_millis(50)).is_err() {
        return Vec::new();
    }
    pending
        .iter()
        .filter_map(|approval| {
            let is_approved = decision(&log, approval).ok().flatten()?;
            Some((approval.clone(), is_approved))
        })
        .collect()
}
