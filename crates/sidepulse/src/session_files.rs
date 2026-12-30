use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use sidepulse_core::{HookEvent, JunieSession, SessionFacts, python_lines, truncate_text};

const INDEX_LINES: usize = 5000;
const TITLE_LENGTH: usize = 72;
const CHUNK_BYTES: u64 = 8192;
const MAX_HEADER_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ROLLOUT_BYTES: u64 = 2 * 1024 * 1024;

pub struct SessionFiles {
    home: PathBuf,
}

impl SessionFiles {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
        }
    }
}

pub fn recent_lines(path: &Path, limit: usize) -> io::Result<Vec<String>> {
    let mut file = File::open(path)?;
    let mut position = file.seek(SeekFrom::End(0))?;
    let mut chunks = Vec::new();
    let mut line_breaks = 0;
    while position > 0 && line_breaks <= limit {
        let size = position.min(CHUNK_BYTES);
        position -= size;
        file.seek(SeekFrom::Start(position))?;
        let mut chunk = Vec::new();
        (&mut file).take(size).read_to_end(&mut chunk)?;
        line_breaks += chunk.iter().filter(|byte| **byte == b'\n').count();
        chunks.push(chunk);
    }
    chunks.reverse();
    let data = chunks.concat();
    let text = String::from_utf8_lossy(&data);
    let lines = python_lines(&text);
    let start = lines.len().saturating_sub(limit);
    Ok(lines[start..]
        .iter()
        .map(|line| (*line).to_owned())
        .collect())
}

fn first_text(row: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| row[*key].as_str())
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

fn newest_row<T>(path: &Path, session_id: &str, read: impl Fn(&Value) -> Option<T>) -> Option<T> {
    let lines = recent_lines(path, INDEX_LINES).ok()?;
    lines
        .iter()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|row| {
            let id = first_text(row, &["id", "sessionId", "session_id"]);
            id.as_deref() == Some(session_id)
        })
        .find_map(|row| read(&row))
}

fn open_regular(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

impl SessionFacts for SessionFiles {
    fn codex_title(&self, session_id: &str) -> Option<String> {
        let path = self.home.join(".codex/session_index.jsonl");
        newest_row(&path, session_id, |row| first_text(row, &["thread_name"]))
            .map(|title| truncate_text(title.trim(), TITLE_LENGTH))
            .filter(|title| !title.is_empty())
    }

    fn junie_session(&self, session_id: &str) -> Option<JunieSession> {
        let path = self.home.join(".junie/sessions/index.jsonl");
        newest_row(&path, session_id, |row| {
            let title = first_text(row, &["taskName", "task_name"]);
            Some(JunieSession {
                title: title
                    .map(|title| truncate_text(title.trim(), TITLE_LENGTH))
                    .filter(|title| !title.is_empty()),
                project_dir: first_text(
                    row,
                    &["projectDir", "project_dir", "projectPath", "project_path"],
                ),
            })
        })
    }

    fn is_plan_review_pending(&self, event: &HookEvent) -> bool {
        is_plan_review_pending(event).unwrap_or(false)
    }

    fn is_memory_consolidation(&self, event: &HookEvent) -> bool {
        memory_session(event).is_some_and(|id| event.session_id == Some(id))
    }
}

fn memory_session(event: &HookEvent) -> Option<String> {
    let path = event.raw["transcript_path"]
        .as_str()
        .filter(|path| !path.is_empty())?;
    let mut header = Vec::new();
    BufReader::new(open_regular(Path::new(path))?)
        .take(MAX_HEADER_BYTES + 1)
        .read_until(b'\n', &mut header)
        .ok()?;
    if header.len() as u64 > MAX_HEADER_BYTES {
        return None;
    }
    let row: Value = serde_json::from_slice(&header).ok()?;
    let source = &row["payload"]["source"];
    let is_memory = row["type"] == "session_meta"
        && (source["internal"] == "memory_consolidation"
            || source["subagent"] == "memory_consolidation");
    first_text(&row["payload"], &["id"]).filter(|_| is_memory)
}

fn is_session_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    let has_lengths = parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]);
    has_lengths && parts.concat().bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn fence_of(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let mark = line
        .chars()
        .next()
        .filter(|mark| matches!(mark, '`' | '~'))?;
    let length = line.chars().take_while(|letter| *letter == mark).count();
    (length >= 3).then(|| &line[..length])
}

fn is_proposed_plan(text: &str) -> bool {
    static PLAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ms)^\s*<proposed_plan>\s*\n(.+?)\n\s*</proposed_plan>\s*$").unwrap()
    });
    let mut visible = Vec::new();
    let mut open_fence: Option<&str> = None;
    for line in python_lines(text) {
        match (fence_of(line), open_fence) {
            (Some(fence), None) => open_fence = Some(fence),
            (Some(fence), Some(open)) => {
                if fence.starts_with(open) {
                    open_fence = None;
                }
            }
            (None, None) => visible.push(line),
            (None, Some(_)) => {}
        }
    }
    PLAN.captures(&visible.join("\n"))
        .is_some_and(|plan| !plan[1].trim().is_empty())
}

fn rollout_tail(path: &Path) -> Option<Vec<u8>> {
    let mut file = open_regular(path)?;
    let start = file
        .metadata()
        .ok()?
        .len()
        .saturating_sub(MAX_ROLLOUT_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.take(MAX_ROLLOUT_BYTES).read_to_end(&mut data).ok()?;
    if start > 0 {
        let end = data.iter().position(|byte| *byte == b'\n')?;
        data.drain(..=end);
    }
    Some(data)
}

fn message_text(content: &Value) -> Option<String> {
    let Some(items) = content.as_array() else {
        return content.as_str().map(str::to_owned);
    };
    let texts: Vec<&str> = items
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect();
    Some(texts.join("\n"))
}

#[derive(Default)]
struct Turn {
    is_plan_mode: bool,
    is_current: bool,
    is_aborted: bool,
    final_text: Option<String>,
}

impl Turn {
    fn read(&mut self, row: &Value, turn_id: &str) {
        let payload = &row["payload"];
        if !payload.is_object() {
            return;
        }
        if row["type"] == "turn_context" {
            *self = Self {
                is_current: payload["turn_id"] == turn_id,
                is_plan_mode: payload["collaboration_mode"]["mode"] == "plan",
                ..Self::default()
            };
            return;
        }
        if !self.is_current || !self.is_plan_mode {
            return;
        }
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("response_item"), Some("message")) => self.read_message(payload, turn_id),
            (Some("event_msg"), Some("turn_aborted" | "task_aborted")) => {
                self.final_text = None;
                self.is_aborted = true;
            }
            _ => {}
        }
    }

    fn read_message(&mut self, payload: &Value, turn_id: &str) {
        let is_final = matches!(payload["phase"].as_str(), Some("final" | "final_answer"));
        match payload["role"].as_str() {
            Some("user") => self.final_text = None,
            Some("assistant") if is_final => {
                let turn = &payload["internal_chat_message_metadata_passthrough"];
                let is_other = turn.get("turn_id").is_some_and(|id| id != turn_id);
                self.final_text = if is_other {
                    None
                } else {
                    message_text(&payload["content"])
                };
            }
            _ => {}
        }
    }
}

fn is_plan_review_pending(event: &HookEvent) -> Option<bool> {
    let session_id = event.session_id.as_deref().filter(|id| is_session_id(id))?;
    let turn_id = event.turn_id.as_deref()?;
    let message = event.raw["last_assistant_message"]
        .as_str()
        .filter(|message| !message.trim().is_empty());
    if message.is_some_and(|message| !is_proposed_plan(message)) {
        return Some(false);
    }
    let path = Path::new(event.raw["transcript_path"].as_str()?);
    let name = path.file_name()?.to_str()?;
    if !path.is_absolute() || !name.ends_with(&format!("{session_id}.jsonl")) {
        return Some(false);
    }
    let mut turn = Turn::default();
    for line in rollout_tail(path)?.split(|byte| *byte == b'\n') {
        if let Ok(row) = serde_json::from_slice(line) {
            turn.read(&row, turn_id);
        }
    }
    let plan = message.map(str::to_owned).or(turn.final_text);
    let is_open = turn.is_current && turn.is_plan_mode && !turn.is_aborted;
    Some(is_open && plan.is_some_and(|plan| is_proposed_plan(&plan)))
}
