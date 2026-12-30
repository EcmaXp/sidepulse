use std::io::{self, Read};
use std::process::ExitCode;
use std::time::Duration;

use clap::Args;
use serde_json::{Map, Value, json};
use sidepulse::client::submit;
use sidepulse::osc::{MAX_OSC_BYTES, parse_osc};
use sidepulse::user_files::{UserFiles, new_id};
use sidepulse_core::{MAX_BYTES, python_json};

use super::say;

const TIMEOUT: Duration = Duration::from_millis(500);
const STATES: [&str; 6] = ["idle", "working", "blocked", "done", "error", "clear"];

#[derive(Debug, Default, Args)]
pub struct ReportArgs {
    #[arg(long)]
    scope: Option<String>,
    #[arg(long, value_parser = STATES, conflicts_with_all = ["json", "osc"])]
    state: Option<String>,
    #[arg(long)]
    app: Option<String>,
    #[arg(long)]
    id: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    title: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    msg: Option<String>,
    #[arg(long)]
    kind: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    progress: Option<i64>,
    #[arg(long)]
    request_id: Option<String>,
    #[arg(
        long,
        conflicts_with = "osc",
        help = "Read a complete JSON report from stdin"
    )]
    json: bool,
    #[arg(
        long,
        value_name = "LINE",
        num_args = 0..=1,
        default_missing_value = "-",
        help = "Decode one OSC 7501 line; omit LINE or use - to read stdin"
    )]
    osc: Option<String>,
}

impl ReportArgs {
    fn fields(&self) -> Map<String, Value> {
        let texts = [
            ("app", &self.app),
            ("id", &self.id),
            ("title", &self.title),
            ("msg", &self.msg),
            ("kind", &self.kind),
        ];
        let texts = texts
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value.clone()?.into())));
        let progress = self.progress.map(|value| ("progress".into(), value.into()));
        texts.chain(progress).collect()
    }

    fn status(&self, input: &mut dyn Read) -> Result<Value, String> {
        let mut fields = self.fields();
        if let Some(line) = &self.osc {
            if self.scope.is_none() {
                return Err("Supply --scope with --osc".into());
            }
            if !fields.is_empty() {
                return Err("Put status fields inside the OSC sequence when using --osc".into());
            }
            let line = if line == "-" {
                read_text(input, MAX_OSC_BYTES + 3)?
            } else {
                line.clone()
            };
            let status = parse_osc(&line).map_err(|error| error.to_string())?;
            return Ok(json!(status));
        }
        let state = self.state.clone();
        let state = state
            .filter(|_| self.scope.is_some())
            .ok_or("Supply --scope and --state")?;
        fields.insert("state".into(), state.into());
        Ok(fields.into())
    }

    fn report(&self, input: &mut dyn Read) -> Result<Value, String> {
        let mut report = if self.json {
            let text = read_text(input, MAX_BYTES + 1)?;
            if text.len() > MAX_BYTES {
                return Err("Report too large".into());
            }
            serde_json::from_str(&text).map_err(|error| error.to_string())?
        } else {
            json!({
                "v": 1,
                "type": "program_status",
                "status": self.status(input)?,
                "scope": self.scope,
            })
        };
        let fields = report.as_object_mut().ok_or("Report must be an object")?;
        if !fields.contains_key("request_id") {
            let id = self.request_id.clone().filter(|id| !id.is_empty());
            let id = id
                .map_or_else(new_id, Ok)
                .map_err(|error| error.to_string())?;
            fields.insert("request_id".into(), id.into());
        }
        Ok(report)
    }
}

fn read_text(input: &mut dyn Read, limit: usize) -> Result<String, String> {
    let mut data = Vec::new();
    let read = input.take(limit as u64).read_to_end(&mut data);
    read.map_err(|error| error.to_string())?;
    String::from_utf8(data).map_err(|_| "The input is not UTF-8".into())
}

pub fn run(arguments: &ReportArgs, files: &UserFiles) -> ExitCode {
    let answer = arguments.report(&mut io::stdin()).and_then(|report| {
        submit(&report, &files.sockets(), TIMEOUT).map_err(|error| error.to_string())
    });
    match answer {
        Ok(answer) => {
            say(&python_json(&answer));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Could not submit status: {error}. Check sidepulse service status.");
            ExitCode::FAILURE
        }
    }
}
