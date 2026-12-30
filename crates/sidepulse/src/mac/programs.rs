use std::env;
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};

const USER_VARIABLES: [&str; 4] = ["HOME", "USER", "LOGNAME", "TMPDIR"];

pub(super) struct Program(Child);

impl Program {
    pub(super) fn status(&mut self) -> Option<Result<ExitStatus, String>> {
        self.0
            .try_wait()
            .map_err(|error| error.to_string())
            .transpose()
    }

    pub(super) fn output(&mut self, limit: u64) -> String {
        let mut output = String::new();
        if let Some(stream) = self.0.stdout.take() {
            let _ = stream.take(limit).read_to_string(&mut output);
        }
        output
    }

    pub(super) fn wait(&mut self) {
        let _ = self.0.wait();
    }

    pub(super) fn end(&mut self) {
        let _ = self.0.kill();
        self.wait();
    }
}

#[expect(clippy::disallowed_methods)]
fn program(name: impl AsRef<OsStr>) -> Command {
    Command::new(name)
}

fn command(line: &[impl AsRef<str>]) -> Result<Command, String> {
    let (name, arguments) = line.split_first().ok_or("no program")?;
    let mut command = program(name.as_ref());
    command
        .args(arguments.iter().map(AsRef::as_ref))
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn spawned(mut command: Command) -> Result<Program, String> {
    command
        .spawn()
        .map(Program)
        .map_err(|error| error.to_string())
}

pub(super) fn start(line: &[impl AsRef<str>]) -> Result<Program, String> {
    spawned(command(line)?)
}

pub(super) fn start_beyond_ctrl_c(line: &[impl AsRef<str>]) -> Result<Program, String> {
    let mut command = command(line)?;
    command.process_group(0);
    spawned(command)
}

pub(super) fn start_for_user(line: &[impl AsRef<str>]) -> Result<Program, String> {
    let mut command = command(line)?;
    let variables = USER_VARIABLES
        .into_iter()
        .filter_map(|name| Some((name, env::var_os(name)?)));
    command
        .envs(variables)
        .env("LANG", "en_US.UTF-8")
        .stdout(Stdio::piped());
    spawned(command)
}

pub(super) fn become_program(name: &Path, arguments: &[String], folder: &Path) -> String {
    let mut command = program(name);
    command.args(arguments).current_dir(folder);
    command.exec().to_string()
}
