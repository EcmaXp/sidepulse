use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};

pub(super) struct Program(Child);

impl Program {
    pub(super) fn status(&mut self) -> Option<Result<ExitStatus, String>> {
        self.0
            .try_wait()
            .map_err(|error| error.to_string())
            .transpose()
    }

    pub(super) fn wait(&mut self) {
        let _ = self.0.wait();
    }
}

#[expect(clippy::disallowed_methods)]
fn command(line: &[impl AsRef<str>]) -> Result<Command, String> {
    let (program, arguments) = line.split_first().ok_or("no program")?;
    let mut command = Command::new(program.as_ref());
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
