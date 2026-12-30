use std::fmt::Display;

use chrono::TimeZone;
use sidepulse_core::{AgentMode, AgentStatus, MonitorSnapshot};

const HEADERS: [&str; 8] = [
    "Provider", "Agent", "Origin", "Mode", "Age", "Event", "Tool", "Cwd",
];
const WIDTHS: [usize; 7] = [9, 22, 18, 20, 8, 18, 16];
const MODE_COLUMN: usize = 3;
const BORDERS: usize = 18;

fn color_of(mode: AgentMode) -> &'static str {
    match mode {
        AgentMode::BlockedError => "31;1",
        AgentMode::WaitingForInput => "33;1",
        AgentMode::ToolRunning => "36;1",
        AgentMode::LongTaskProgress => "35;1",
        AgentMode::Working => "34;1",
        AgentMode::Completed => "32;1",
        AgentMode::IdleReady | AgentMode::Unknown => "37",
    }
}

fn colored(text: &str, code: &str, has_color: bool) -> String {
    if has_color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn fitted(text: &str, width: usize) -> String {
    let length = text.chars().count();
    if length <= width {
        return format!("{text}{}", " ".repeat(width - length));
    }
    let mut short: String = text.chars().take(width - 1).collect();
    short.push('.');
    short
}

fn duration(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m{seconds:02}s"),
        (hours, minutes, _) => format!("{hours}h{minutes:02}m"),
    }
}

fn separator(widths: &[usize]) -> String {
    let lines: Vec<String> = widths.iter().map(|width| "-".repeat(width + 2)).collect();
    format!("+{}+", lines.join("+"))
}

fn row(cells: &[&str], widths: &[usize], mode: Option<AgentMode>, has_color: bool) -> String {
    let cells: Vec<String> = cells
        .iter()
        .zip(widths)
        .enumerate()
        .map(|(column, (cell, width))| {
            let text = fitted(cell, *width);
            match mode.filter(|_| column == MODE_COLUMN) {
                Some(mode) => format!(" {} ", colored(&text, color_of(mode), has_color)),
                None => format!(" {text} "),
            }
        })
        .collect();
    format!("|{}|", cells.join("|"))
}

fn reason(status: &AgentStatus, snapshot: &MonitorSnapshot) -> String {
    let named = |name: &str, value: &Option<String>| {
        let value = value.as_deref().filter(|value| !value.is_empty());
        value.map_or_else(String::new, |value| format!(" {name}={value}"))
    };
    format!(
        "{}: {} event={}{}{} age={}s{}{}",
        status.display_name,
        status.mode.label(),
        status.event_name,
        named("origin", &status.origin),
        named("tool", &status.tool_name),
        status.age_seconds(snapshot.collected_at) as u64,
        if status.stale { " stale" } else { "" },
        named("cwd", &status.cwd),
    )
}

pub struct ViewOptions {
    pub shows_all: bool,
    pub has_color: bool,
    pub columns: usize,
}

pub fn render<Zone: TimeZone<Offset: Display>>(
    snapshot: &MonitorSnapshot,
    options: &ViewOptions,
    zone: &Zone,
) -> String {
    let width = options.columns.max(80);
    let mut statuses: Vec<&AgentStatus> = snapshot.statuses.iter().collect();
    if options.shows_all {
        statuses.extend(&snapshot.stale_statuses);
    }
    statuses.sort_by_key(|status| {
        let time = status.updated_at.timestamp_micros();
        (status.mode.priority(), std::cmp::Reverse(time))
    });
    let aggregate = &snapshot.aggregate;
    let paint = |text: &str, code: &str| colored(text, code, options.has_color);
    let mut lines = vec![
        format!(
            "{}  aggregate={}  sessions={}  updated={}",
            paint("SidePulse", "1"),
            paint(aggregate.mode.label(), color_of(aggregate.mode)),
            statuses.len(),
            snapshot
                .collected_at
                .with_timezone(zone)
                .format("%Y-%m-%d %H:%M:%S"),
        ),
        format!(
            "active={}  inactive={}",
            aggregate.active_count, aggregate.stale_count
        ),
        "=".repeat(width.min(120)),
    ];
    lines.push(match &aggregate.representative {
        Some(status) => {
            let text = paint(&reason(status, snapshot), color_of(status.mode));
            format!("reason: {text}")
        }
        None => "reason: no active session status".into(),
    });
    lines.extend([String::new(), "Sessions".into()]);
    if statuses.is_empty() {
        lines.push("  none".into());
        return lines.join("\n");
    }
    let fixed = WIDTHS.iter().sum::<usize>() + BORDERS;
    let mut widths = WIDTHS.to_vec();
    widths.push(width.min(140).saturating_sub(fixed).max(18));
    lines.extend([
        separator(&widths),
        row(&HEADERS, &widths, None, false),
        separator(&widths),
    ]);
    for status in statuses {
        let text = |value: &'_ Option<String>| {
            let value = value.clone().filter(|value| !value.is_empty());
            value.unwrap_or_else(|| "-".into())
        };
        let cells = [
            status.provider.clone(),
            status.display_name.clone(),
            text(&status.origin),
            status.mode.label().into(),
            duration(status.age_seconds(snapshot.collected_at)),
            status.event_name.clone(),
            text(&status.tool_name),
            text(&status.cwd),
        ];
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        lines.push(row(&cells, &widths, Some(status.mode), options.has_color));
    }
    lines.push(separator(&widths));
    lines.join("\n")
}
