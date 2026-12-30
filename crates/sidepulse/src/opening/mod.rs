mod desktop;
mod live;
mod request;
mod start;
mod targets;
mod terminals;

pub use desktop::claude_desktop_session;
pub use live::{LiveTerminal, ProcessTable, TerminalOwner, live_terminal};
pub use request::{ResumeRequest, Resumption, clear_old_requests, shell_line, take_request};
pub use start::{Start, start_for};
pub use targets::{Agent, AgentCommand, Installed, Target, choose, is_allowed_link};
pub use terminals::{
    Launch, Script, focus_agent, focus_title, installed_terminal, start_in_terminal,
};

use sidepulse_core::{AgentStatus, provider_label};

use crate::menu::{
    MenuSettings, OpenAction, TerminalApp, is_live_in_herdr, is_remote, is_t3_origin,
};

pub trait Desk: Installed {
    fn live_terminal(&self, status: &AgentStatus) -> Option<LiveTerminal>;
    fn terminal_app(&self, terminal: TerminalApp) -> Option<String>;
    fn launch(&self, launch: &Launch) -> Result<bool, String>;
    fn open_link(&self, link: &str) -> Result<(), String>;
    fn save_request(&self, command: &AgentCommand, title: &str) -> Result<Resumption, String>;
}

fn focus_running(status: &AgentStatus, desk: &dyn Desk) -> Result<bool, String> {
    let Some(terminal) = desk.live_terminal(status) else {
        return Ok(false);
    };
    let launch = terminal.app.and_then(|app| focus_agent(app, &terminal.tty));
    if launch.is_some_and(|launch| desk.launch(&launch) == Ok(true)) {
        return Ok(true);
    }
    Err(format!(
        "{} is running, but its terminal tab could not be selected.",
        provider_label(&status.provider)
    ))
}

fn resume(
    status: &AgentStatus,
    command: &AgentCommand,
    settings: &MenuSettings,
    desk: &dyn Desk,
) -> Result<(), String> {
    let custom = settings.custom_terminal.trim();
    let title = terminals::title_of(status);
    if let Some(launches) = focus_title(settings.terminal, custom, status, &title) {
        for launch in launches {
            if desk.launch(&launch) == Ok(true) {
                return Ok(());
            }
        }
    }
    let resumption = desk.save_request(command, &title)?;
    let installed = |terminal| desk.terminal_app(terminal);
    let launches = start_in_terminal(settings.terminal, custom, &resumption, &installed);
    let mut result = Err("no terminal can open this session".to_owned());
    for launch in launches {
        result = desk.launch(&launch).and_then(|is_done| {
            let refusal = "the terminal did not open this session";
            is_done.then_some(()).ok_or_else(|| refusal.to_owned())
        });
        if result.is_ok() {
            break;
        }
    }
    result
}

pub fn open_session(
    status: &AgentStatus,
    settings: &MenuSettings,
    desk: &dyn Desk,
) -> Result<(), String> {
    if is_remote(status) {
        return Ok(());
    }
    let agent = provider_label(&status.provider);
    if is_live_in_herdr(status) {
        return Err(format!("{agent} is running in Herdr. Open its pane there."));
    }
    let origin = targets::origin_of(status);
    let requested = settings.open_action(&status.provider, origin.as_deref());
    if requested.is_none() && targets::is_junie_in_ide(status) {
        return Err(format!(
            "{agent} belongs to a JetBrains IDE. Open its project there."
        ));
    }
    let is_hosted =
        is_t3_origin(origin.as_deref()) || targets::jetbrains_terminal(status).is_some();
    if !is_hosted && focus_running(status, desk)? {
        return Ok(());
    }
    let Some((action, target)) = choose(status, settings, desk) else {
        return Err(format!("No open action available for {agent}."));
    };
    if is_hosted && action == OpenAction::Terminal && focus_running(status, desk)? {
        return Ok(());
    }
    match target {
        Target::Link(link) if is_allowed_link(&link) => desk.open_link(&link),
        Target::Link(_) => Err("this link is not one of an agent".into()),
        Target::App(bundle) => match desk.launch(&Launch::Bundle(bundle))? {
            true => Ok(()),
            false => Err("the app of this session did not open".into()),
        },
        Target::Resume(command) => resume(status, &command, settings, desk),
    }
}
