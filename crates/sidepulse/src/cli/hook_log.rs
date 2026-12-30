use std::collections::HashMap;
use std::env;
use std::io::{self, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::time::Duration;

use chrono::Utc;
use sidepulse::agents::expanded;
use sidepulse::client::submit;
use sidepulse::hook::{HookCall, HookWorld, log_hook};
use sidepulse::mac::ancestry_of_this_process;
use sidepulse::user_files::{UserFiles, new_id};

const PROVIDERS: [&str; 6] = ["codex", "claude", "grok", "cursor", "junie", "antigravity"];
const TIMEOUT: Duration = Duration::from_millis(200);

fn named(arguments: &[String], name: &str) -> Option<String> {
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        if word == name {
            return words.next().cloned();
        }
        let value = word
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='));
        if let Some(value) = value {
            return Some(value.to_owned());
        }
    }
    None
}

fn call_of(arguments: &[String], files: &UserFiles) -> Option<HookCall> {
    Some(HookCall {
        provider: named(arguments, "--provider")
            .filter(|provider| PROVIDERS.contains(&provider.as_str()))?,
        log: expanded(&named(arguments, "--log")?, files.home()),
        event: named(arguments, "--event"),
    })
}

fn environment() -> HashMap<String, String> {
    env::vars_os()
        .map(|(name, value)| {
            let text = |text: std::ffi::OsString| text.to_string_lossy().into_owned();
            (text(name), text(value))
        })
        .collect()
}

fn log_call(call: &HookCall, files: UserFiles) {
    let mut input = Vec::new();
    let request_id = new_id();
    if io::stdin().read_to_end(&mut input).is_err() {
        return;
    }
    let sockets = files.sockets();
    let host = nix::unistd::gethostname().unwrap_or_default();
    let world = HookWorld {
        env: environment(),
        files,
        now: Utc::now(),
        host: host.to_string_lossy().into_owned(),
        request_id: request_id.unwrap_or_default(),
        ancestry: &ancestry_of_this_process,
        send: &|report| {
            let _ = submit(report, &sockets, TIMEOUT);
        },
    };
    log_hook(call, &input, &world);
}

pub fn run(arguments: &[String]) {
    let files = UserFiles::find(|name| env::var_os(name));
    let Some((files, call)) = files
        .ok()
        .and_then(|files| Some((files.clone(), call_of(arguments, &files)?)))
    else {
        let _ = writeln!(
            io::stderr(),
            "usage: sidepulse hook-log --provider {{{}}} --log PATH [--event NAME]",
            PROVIDERS.join(",")
        );
        return;
    };
    panic::set_hook(Box::new(|_| {}));
    let _ = panic::catch_unwind(AssertUnwindSafe(|| log_call(&call, files)));
    if let Some(answer) = call.answer() {
        let _ = writeln!(io::stdout(), "{answer}");
    }
}
