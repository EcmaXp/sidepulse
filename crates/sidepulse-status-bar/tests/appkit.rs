use std::env;
use std::process::ExitCode;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSSlider};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde_json::json;
use sidepulse::menu::{
    Action, Entry, MenuDevice, MenuInput, MenuSettings, MenuState, Motion, menu, menu_devices,
    menu_without_service,
};
use sidepulse::settings::Settings;
use sidepulse_core::MonitorSnapshot;
use sidepulse_status_bar::alerts::question;
use sidepulse_status_bar::glyph::GlyphView;
use sidepulse_status_bar::icons::{FRAMES, SIDE, session_icon, state_symbol};
use sidepulse_status_bar::items::{Filler, chosen, with_brightness};

type Test = (&'static str, fn(MainThreadMarker));

const STATES: [MenuState; 4] = [
    MenuState::Idle,
    MenuState::Working,
    MenuState::Done,
    MenuState::Ask,
];

fn snapshot() -> MonitorSnapshot {
    let status = |provider: &str, mode: &str, origin: &str| {
        json!({
            "provider": provider,
            "agent_id": format!("{provider}:1"),
            "display_name": provider,
            "event_name": "UserPromptSubmit",
            "mode": mode,
            "session_id": format!("{provider}-1"),
            "origin": origin,
            "cwd": "/tmp/quoted \" folder",
            "updated_at": "2026-12-30T10:00:00+00:00",
            "stale": false,
        })
    };
    let statuses = [
        status("claude", "working", "Claude CLI"),
        status("codex", "waiting_for_input", "VS Code"),
        status("someone", "completed", ""),
    ];
    serde_json::from_value(json!({
        "aggregate": {"mode": "working", "active_count": 2, "stale_count": 0},
        "statuses": statuses,
        "stale_statuses": [],
        "collected_at": "2026-12-30T10:00:01+00:00",
    }))
    .unwrap()
}

fn entries() -> Vec<Entry> {
    let document = json!({"devices": [
        {"id": "one", "name": "Desk", "display": "agent", "brightness": 128},
    ]});
    let settings = Settings::parse(&document, "/nowhere".as_ref());
    menu(&MenuInput {
        snapshot: &snapshot(),
        settings: &settings,
        menu_settings: &MenuSettings::parse(&document, &settings),
        devices: &menu_devices(&[], &settings),
        errors: &serde_json::Map::new(),
    })
}

fn items(menu: &NSMenu) -> Vec<Retained<NSMenuItem>> {
    menu.itemArray().to_vec()
}

fn assert_same(menu: &NSMenu, entries: &[Entry], actions: &[Action]) {
    let items = items(menu);
    assert_eq!(items.len(), entries.len());
    for (item, entry) in items.iter().zip(entries) {
        let entry = match entry {
            Entry::Separator => {
                assert!(item.isSeparatorItem());
                continue;
            }
            Entry::Slider(device) => {
                let view = item.view().unwrap();
                let slider = view.subviews().firstObject().unwrap();
                let slider = slider.downcast::<NSSlider>().unwrap();
                assert_eq!(slider.doubleValue(), f64::from(device.brightness));
                let expected = Action::SetBrightness(device.clone());
                assert_eq!(chosen(actions, slider.tag()), Some(&expected));
                continue;
            }
            Entry::Item(entry) => entry,
        };
        assert_eq!(item.title().to_string(), entry.title);
        assert_eq!(item.state() == 1, entry.is_on);
        assert_eq!(item.keyEquivalent().to_string(), entry.key);
        assert_eq!(item.toolTip().map(|text| text.to_string()), entry.tooltip);
        if entry.children.is_empty() {
            assert_eq!(item.action().is_some(), entry.action.is_some());
        }
        if entry.action.is_some() {
            assert_eq!(chosen(actions, item.tag()), entry.action.as_ref());
        }
        match item.submenu() {
            Some(submenu) => assert_same(&submenu, &entry.children, actions),
            None => assert!(entry.children.is_empty()),
        }
    }
}

fn a_menu_holds_every_entry_with_its_own_action(marker: MainThreadMarker) {
    let target = NSObject::new();
    let target: &AnyObject = &target;
    for entries in [entries(), menu_without_service("no service")] {
        let mut filler = Filler::new(target, marker);
        let menu = NSMenu::new(marker);
        filler.fill(&menu, entries.clone());
        assert_same(&menu, &entries, &filler.actions);
        assert_eq!(chosen(&filler.actions, -1), None);
        assert_eq!(chosen(&filler.actions, 1000), None);
    }
}

fn a_slider_changes_only_the_brightness(_marker: MainThreadMarker) {
    let device = |brightness| MenuDevice {
        brightness,
        ..entries()
            .into_iter()
            .find_map(|entry| match entry {
                Entry::Item(item) => item.children.into_iter().find_map(|child| match child {
                    Entry::Slider(device) => Some(device),
                    _ => None,
                }),
                _ => None,
            })
            .unwrap()
    };
    let action = Action::SetBrightness(device(128));
    for (value, expected) in [(-4.0, 0), (12.5, 12), (13.5, 14), (999.0, 255)] {
        let changed = with_brightness(&action, value);
        assert_eq!(changed, Some(Action::SetBrightness(device(expected))));
    }
    assert_eq!(with_brightness(&Action::Quit, 1.0), None);
}

fn opaque_pixels(image: &NSImage) -> usize {
    let data = image.TIFFRepresentation().unwrap();
    data.to_vec().iter().filter(|byte| **byte != 0).count()
}

fn every_session_has_an_icon_in_every_frame(_marker: MainThreadMarker) {
    for state in STATES {
        assert!(state_symbol(state).is_some(), "{state:?}");
    }
    for status in &snapshot().statuses {
        let still = session_icon(status, None).unwrap();
        assert!(still.size().width > SIDE);
        assert!(opaque_pixels(&still) > 100);
        let first = session_icon(status, Some(0)).unwrap();
        let later = session_icon(status, Some(FRAMES / 3)).unwrap();
        let moves = MenuState::of(status.mode).motion().is_some();
        let bytes = |image: &NSImage| image.TIFFRepresentation().unwrap().to_vec();
        assert_eq!(bytes(&first) != bytes(&later), moves, "{}", status.provider);
        let again = session_icon(status, Some(FRAMES / 3 + FRAMES)).unwrap();
        assert!(Retained::as_ptr(&later) == Retained::as_ptr(&again));
    }
}

fn the_glyph_moves_only_while_it_plays(marker: MainThreadMarker) {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIDE, SIDE));
    let view = GlyphView::new(frame, marker);
    assert!(!view.has_picture());
    view.play(MenuState::Working, Motion::Spin);
    assert!(view.has_picture() && !view.isHidden());
    assert_eq!(view.motions(), ["transform.rotation.z"]);
    view.play(MenuState::Ask, Motion::Pulse);
    let mut motions = view.motions();
    motions.sort();
    assert_eq!(motions, ["opacity", "transform.scale"]);
    view.rest();
    assert!(view.isHidden() && view.motions().is_empty());
}

fn the_menu_without_a_service_offers_a_start_and_a_way_out(_marker: MainThreadMarker) {
    let titles: Vec<String> = menu_without_service("no answer")
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.title),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles[1..],
        [
            "Service unavailable: no answer",
            "Start Background Service",
            "Settings...",
            "Quit",
        ]
    );
}

fn the_question_before_the_end_warns_about_sleep(marker: MainThreadMarker) {
    let alert = question(marker);
    let details = alert.informativeText().to_string();
    assert!(details.contains("this Mac may sleep with its lid closed"));
    let buttons = alert.buttons().to_vec();
    let titles: Vec<String> = buttons
        .iter()
        .map(|button| button.title().to_string())
        .collect();
    let expected = ["Quit Status Bar Only", "Stop Service and Quit", "Cancel"];
    assert_eq!(titles, expected);
}

const TESTS: [Test; 6] = [
    (
        "the_menu_without_a_service_offers_a_start_and_a_way_out",
        the_menu_without_a_service_offers_a_start_and_a_way_out,
    ),
    (
        "the_question_before_the_end_warns_about_sleep",
        the_question_before_the_end_warns_about_sleep,
    ),
    (
        "a_menu_holds_every_entry_with_its_own_action",
        a_menu_holds_every_entry_with_its_own_action,
    ),
    (
        "a_slider_changes_only_the_brightness",
        a_slider_changes_only_the_brightness,
    ),
    (
        "every_session_has_an_icon_in_every_frame",
        every_session_has_an_icon_in_every_frame,
    ),
    (
        "the_glyph_moves_only_while_it_plays",
        the_glyph_moves_only_while_it_plays,
    ),
];

fn main() -> ExitCode {
    let words: Vec<String> = env::args().skip(1).collect();
    let has = |flag: &str| words.iter().any(|word| word == flag);
    let is_ignored_only = has("--ignored");
    if has("--list") {
        for (name, _) in TESTS.iter().filter(|_| !is_ignored_only) {
            println!("{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let names: Vec<&String> = words.iter().filter(|word| !word.starts_with('-')).collect();
    let marker = MainThreadMarker::new().unwrap();
    for (name, test) in TESTS {
        if names.is_empty() || names.iter().any(|wanted| name.contains(wanted.as_str())) {
            test(marker);
            println!("test {name} ... ok");
        }
    }
    ExitCode::SUCCESS
}
