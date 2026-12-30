use std::env;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::request::{ResumeRequest, take_request};
use super::terminals::window_title;

#[derive(Debug, PartialEq, Eq)]
pub struct Start {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    pub title: String,
}

fn is_program(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}

fn found_in(path: &OsStr, name: &str) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(|candidate| is_program(candidate))
}

fn printable(text: &str) -> String {
    text.chars().filter(|letter| !letter.is_control()).collect()
}

fn start_of(request: ResumeRequest, path: &OsStr) -> Result<Start, String> {
    let ResumeRequest { command, title, .. } = request;
    if !command.folder.is_dir() {
        let folder = printable(&command.folder.to_string_lossy());
        return Err(format!("the folder of this session is gone: {folder}"));
    }
    let name = command.agent.program();
    let program = found_in(path, name).ok_or_else(|| format!("{name} is not on the PATH"))?;
    let short: String = command.session.chars().take(8).collect();
    Ok(Start {
        program,
        arguments: command.agent.arguments(&command.session),
        folder: command.folder,
        title: printable(&window_title(&title, &short)),
    })
}

pub fn start_for(folder: &Path, id: &str, path: &OsStr, now: SystemTime) -> Result<Start, String> {
    let request = take_request(folder, id, now).map_err(|error| error.to_string())?;
    start_of(request, path)
}
