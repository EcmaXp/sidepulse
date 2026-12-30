use std::process::ExitCode;
use std::time::Duration;

use clap::Args;
use serde_json::{Value, json};
use sidepulse::agents::{AgentConfig, detect_configs};
use sidepulse::client::submit;
use sidepulse::user_files::UserFiles;

use super::say;

const TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Args)]
pub struct DoctorArgs {
    #[arg(long, help = "Print machine-readable JSON")]
    json: bool,
}

fn describe(config: &AgentConfig) -> String {
    let listed = |items: Vec<String>| {
        if items.is_empty() {
            "-".to_owned()
        } else {
            items.join(", ")
        }
    };
    let logs = config.logs.iter().map(|log| log.display().to_string());
    format!(
        "{}:\n  config: {} ({})\n  hooks enabled: {}\n  events: {}\n  logs: {}",
        config.provider,
        config.path.display(),
        if config.exists { "found" } else { "missing" },
        if config.has_hooks { "True" } else { "False" },
        listed(config.events.clone()),
        listed(logs.collect()),
    )
}

pub fn run(arguments: &DoctorArgs, files: &UserFiles) -> ExitCode {
    let configs = detect_configs(files);
    let state = submit(
        &json!({"v": 1, "type": "get_state"}),
        &files.sockets(),
        TIMEOUT,
    );
    if arguments.json {
        let rows: Vec<Value> = configs.iter().map(AgentConfig::to_json).collect();
        let t3code = state.map_or(Value::Null, |state| state["runtime"]["t3code"].clone());
        let answer = json!({"providers": rows, "not_checked": ["herdr"], "t3code": t3code});
        say(&format!("{answer:#}"));
        return ExitCode::SUCCESS;
    }
    for config in &configs {
        say(&describe(config));
    }
    say("herdr: not checked");
    let service = match state {
        Ok(_) => "answers".to_owned(),
        Err(error) => error.to_string(),
    };
    say(&format!("background service: {service}"));
    ExitCode::SUCCESS
}
