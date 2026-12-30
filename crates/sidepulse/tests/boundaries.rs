use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const LINKED_CRATES: [&str; 4] = [
    "sidepulse",
    "sidepulse-core",
    "sidepulse-device",
    "sidepulse-status-bar",
];
const FORBIDDEN_CRATES: [&str; 2] = ["sidepulse-helpers", "sidepulse-platform"];
const PROGRAM_STARTS: [&str; 18] = [
    "process::Command",
    "Command::new",
    "posix_spawn",
    "execv",
    "libc::system",
    "fork(",
    "pmset\"",
    "sudo\"",
    "caffeinate\"",
    "ioreg\"",
    "system_profiler\"",
    "launchctl\"",
    "NSTask",
    "NSAppleScript",
    "openApplicationAtURL",
    "openFile",
    "openURLs",
    "launchApplication",
];
const DEVICE_ACCESS: [&str; 4] = ["nusb::", "objc2_io_kit", "IOServiceOpen", "/Volumes"];

fn crates_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

fn program_text(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    let end = text.find("#[cfg(test)]").unwrap_or(text.len());
    text[..end].to_owned()
}

fn uses_outside_mac(words: &[&str]) -> Vec<String> {
    let mut uses = Vec::new();
    for name in LINKED_CRATES {
        let source = crates_folder().join(name).join("src");
        let mut files = Vec::new();
        sources(&source, &mut files);
        assert!(!files.is_empty());
        for path in files {
            let inner = path.strip_prefix(&source).unwrap();
            if name == "sidepulse" && inner.starts_with("mac") {
                continue;
            }
            let text = program_text(&path);
            for word in words {
                if text.contains(word) {
                    uses.push(format!("{name}/{}: {word}", inner.display()));
                }
            }
        }
    }
    uses
}

fn linked_packages(lock: &str, root: &str) -> BTreeSet<String> {
    let mut needs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for package in lock.split("[[package]]").skip(1) {
        let quoted = |line: &str| line.split('"').nth(1).unwrap_or_default().to_owned();
        let name = quoted(
            package
                .lines()
                .find(|line| line.starts_with("name"))
                .unwrap(),
        );
        let dependencies = package
            .lines()
            .filter(|line| line.starts_with(" \""))
            .map(|line| quoted(line).split(' ').next().unwrap().to_owned());
        needs.entry(name).or_default().extend(dependencies);
    }
    let mut linked = BTreeSet::new();
    let mut waiting = vec![root.to_owned()];
    while let Some(name) = waiting.pop() {
        if linked.insert(name.clone()) {
            waiting.extend(needs[&name].iter().cloned());
        }
    }
    linked
}

#[test]
fn only_the_mac_module_starts_programs() {
    assert_eq!(uses_outside_mac(&PROGRAM_STARTS), Vec::<String>::new());
}

#[test]
fn only_the_mac_module_reaches_devices_and_the_registry() {
    assert_eq!(uses_outside_mac(&DEVICE_ACCESS), Vec::<String>::new());
}

#[test]
fn the_service_does_not_link_the_crates_that_start_programs() {
    let lock = fs::read_to_string(crates_folder().join("../Cargo.lock")).unwrap();
    let linked = linked_packages(&lock, "sidepulse");
    assert!(linked.contains("sidepulse-device"));
    for name in FORBIDDEN_CRATES {
        assert!(lock.contains(&format!("name = \"{name}\"")));
        assert!(!linked.contains(name), "{name}");
    }
}

fn count_in(folder: &Path, word: &str) -> BTreeMap<String, usize> {
    let mut files = Vec::new();
    sources(folder, &mut files);
    files
        .iter()
        .filter(|path| path.file_name().is_some_and(|name| name != "boundaries.rs"))
        .map(|path| {
            let name = path.strip_prefix(folder).unwrap().display().to_string();
            (name, program_text(path).matches(word).count())
        })
        .filter(|(_, count)| *count > 0)
        .collect()
}

#[test]
fn the_real_mac_is_made_in_one_place_and_never_by_a_test() {
    let crate_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = crate_folder.join("src");
    let once = |file: &str| BTreeMap::from([(file.to_owned(), 1)]);
    assert_eq!(count_in(&source, "RealMac::new("), once("service.rs"));
    assert_eq!(count_in(&source, "SleepSwitch::real("), once("mac/mod.rs"));
    assert_eq!(count_in(&source, "Command::new("), once("mac/programs.rs"));
    let terminals = once("opening/terminals.rs");
    assert_eq!(count_in(&source, "/usr/bin/open\""), terminals);
    assert_eq!(count_in(&source, "osascript"), terminals);
    assert_eq!(
        count_in(&source, "programs::start"),
        BTreeMap::from([
            ("mac/launch.rs".to_owned(), 1),
            ("mac/opener.rs".to_owned(), 1),
            ("mac/switch.rs".to_owned(), 1),
        ])
    );
    assert_eq!(
        count_in(&source, "RealLaunchControl::new("),
        once("mac/mod.rs")
    );
    assert_eq!(
        count_in(&source, "launch_control("),
        BTreeMap::from([
            ("cli/service.rs".to_owned(), 1),
            ("mac/mod.rs".to_owned(), 1),
        ])
    );
    assert_eq!(
        count_in(&source, "connected_hardware(&"),
        once("cli/write.rs")
    );
    assert_eq!(count_in(&source, "return act("), once("main.rs"));
    let tests = crate_folder.join("tests");
    for word in [
        "RealMac",
        "mac::launch_control",
        "mac::connected_hardware",
        "\"stop\"",
        "\"restart\"",
        "\"start\"",
        "\"write\"",
        "mac::sensors",
        "--act",
        "service::act",
        "rehearse(",
    ] {
        assert_eq!(count_in(&tests, word), BTreeMap::new(), "{word}");
    }
}

#[test]
fn the_menu_bar_starts_programs_and_opens_links_in_one_place_each() {
    let source = crates_folder().join("sidepulse-status-bar/src");
    let once = |file: &str| BTreeMap::from([(file.to_owned(), 1)]);
    assert_eq!(count_in(&source, " launch_control("), once("perform.rs"));
    assert_eq!(count_in(&source, ".openURL("), once("desk.rs"));
    assert_eq!(count_in(&source, "Err(become_agent("), once("main.rs"));
    assert_eq!(count_in(&source, "app::run("), once("main.rs"));
    assert_eq!(count_in(&source, ".stop(false)"), once("perform.rs"));
    assert_eq!(count_in(&source, ".stop("), once("perform.rs"));
    assert_eq!(count_in(&source, "context.stop_service("), once("app.rs"));
    assert_eq!(
        count_in(&source, "mac::launch("),
        BTreeMap::from([("desk.rs".to_owned(), 1), ("perform.rs".to_owned(), 1)])
    );
    let tests = crates_folder().join("sidepulse-status-bar/tests");
    for word in [
        "\"run\"",
        "app::run",
        "MacDesk",
        "NSStatusBar",
        "runModal",
        "launch_control",
        "stop_service",
        "StartService",
        "OpenSettings",
        "OpenSession",
    ] {
        assert_eq!(count_in(&tests, word), BTreeMap::new(), "{word}");
    }
}
