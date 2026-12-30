use std::path::Path;

use serde_json::{Value, json};
use sidepulse::menu::{MenuSettings, MenuState, Motion, OpenAction, TerminalApp, menu_devices};
use sidepulse::settings::Settings;

fn parsed(document: &Value) -> MenuSettings {
    let settings = Settings::parse(document, Path::new("/nowhere"));
    MenuSettings::parse(document, &settings)
}

#[test]
fn every_terminal_of_the_settings_file_has_its_name() {
    for (name, expected) in [
        ("terminal", TerminalApp::Terminal),
        ("iterm", TerminalApp::ITerm),
        ("ghostty", TerminalApp::Ghostty),
        ("warp", TerminalApp::Warp),
        ("kitty", TerminalApp::Kitty),
        ("wezterm", TerminalApp::WezTerm),
        ("alacritty", TerminalApp::Alacritty),
        ("custom", TerminalApp::Custom),
        ("someone's", TerminalApp::Terminal),
    ] {
        let settings = parsed(&json!({"session_terminal": {"app": name, "custom_path": "/x"}}));
        assert_eq!(settings.terminal, expected, "{name}");
        assert_eq!(settings.custom_terminal, "/x");
    }
}

#[test]
fn a_way_to_open_is_found_by_origin_before_provider() {
    let settings = parsed(&json!({"session_open_preferences": {
        "origin:codex:codex_cli": "terminal",
        "origin:vs_code": "vscode",
        "codex": "app",
        "junie": "jetbrains",
        "t3code": "t3code",
        "claude": "nothing",
    }}));
    for (provider, origin, expected) in [
        ("Codex", Some("Codex CLI"), Some(OpenAction::Terminal)),
        ("codex", Some(" VS - Code! "), Some(OpenAction::VsCode)),
        ("codex", Some("Other"), Some(OpenAction::App)),
        ("codex", None, Some(OpenAction::App)),
        ("junie", None, Some(OpenAction::JetBrains)),
        ("codex", Some("Codex in T3 Code"), Some(OpenAction::T3)),
        ("claude", None, None),
        ("grok", None, Some(OpenAction::Terminal)),
    ] {
        let found = settings.open_action(provider, origin);
        assert_eq!(found, expected, "{provider} {origin:?}");
    }
}

#[test]
fn a_device_without_a_model_is_named_after_its_folder() {
    let settings = Settings::parse(&json!({}), Path::new("/nowhere"));
    for (root, expected) in [
        ("/dev/sidepulse-usb/Dot-020-007", "SidePulse Dot"),
        ("/x/Dot-020-07", "Dot-020-07"),
        ("/x/Dot-020-0a7", "Dot-020-0a7"),
        ("/x/Dot-20-007", "Dot-20-007"),
        ("/x/Pulse Dot", "SidePulse Dot"),
        ("/x/SIDEPULSE PRO", "SidePulse Pro"),
        ("/", "SidePulse Device"),
    ] {
        let devices = menu_devices(&[json!({"root": root})], &settings);
        assert_eq!(devices[0].name, expected, "{root}");
    }
}

#[test]
fn only_work_and_questions_move() {
    let states = [
        (MenuState::Idle, "circle", None),
        (
            MenuState::Working,
            "arrow.triangle.2.circlepath",
            Some(Motion::Spin),
        ),
        (MenuState::Done, "checkmark.circle", None),
        (MenuState::Ask, "questionmark.circle", Some(Motion::Pulse)),
    ];
    for (state, symbol, motion) in states {
        assert_eq!(state.symbol(), symbol);
        assert_eq!(state.motion(), motion);
    }
}
