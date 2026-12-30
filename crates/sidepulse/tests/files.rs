use std::fs::{self, File};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sidepulse::awake::Marker;
use sidepulse::devices::FileError;
use sidepulse::files::{
    JournalFile, MarkerFile, SettingsFile, lock_device, lock_exclusively, write_synced,
};
use sidepulse::outputs::SettingsStore;
use sidepulse::runtime::Journal;
use tempfile::tempdir;

#[test]
fn a_marker_outlives_the_service_that_set_it() {
    let home = tempdir().unwrap();
    let path = home.path().join("state/disablesleep");
    let mut marker = MarkerFile::open(&path).unwrap();
    assert!(!marker.is_set());
    marker.set().unwrap();
    drop(marker);

    let mut marker = MarkerFile::open(&path).unwrap();
    assert!(marker.is_set());
    marker.clear().unwrap();
    assert!(!marker.is_set());
    drop(marker);
    assert!(!MarkerFile::open(&path).unwrap().is_set());
}

#[test]
fn a_marker_of_a_live_service_cannot_be_taken() {
    let home = tempdir().unwrap();
    let path = home.path().join("disablesleep");
    let marker = MarkerFile::open(&path).unwrap();
    assert!(MarkerFile::open(&path).is_err());
    assert!(lock_exclusively(&path).is_err());
    drop(marker);
    assert!(MarkerFile::open(&path).is_ok());
}

#[test]
fn a_long_history_keeps_its_newest_whole_rows() {
    let home = tempdir().unwrap();
    let path = home.path().join("state/status-history.jsonl");
    let mut journal = JournalFile::with_limits(path.clone(), 200, 100);
    for number in 0..50 {
        journal.record(&json!({"number": number})).unwrap();
        let size = fs::metadata(&path).unwrap().len();
        assert!(size <= 200);
        assert!(number < 6 || size >= 80);
    }
    let rows: Vec<Value> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let numbers: Vec<_> = rows
        .iter()
        .map(|row| row["number"].as_i64().unwrap())
        .collect();
    assert_eq!(numbers.last(), Some(&49));
    assert!(numbers.windows(2).all(|pair| pair[1] == pair[0] + 1));
}

#[test]
fn a_device_lock_has_the_name_that_python_gives_it() {
    let home = tempdir().unwrap();
    let locks = home.path().join("device-locks");
    let _lock = lock_device(&locks, Path::new("/dev/sidepulse-usb/Dot-020-007")).unwrap();
    let names: Vec<_> = fs::read_dir(&locks)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(
        names,
        ["aa5f9179fd9476399708ea198d15948b5c947e5235ffa81bd3ed96bdf2dc241c"]
    );
    assert!(
        File::open(locks.join(&names[0]))
            .unwrap()
            .try_lock()
            .is_err()
    );
    assert_eq!(
        fs::metadata(&locks).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn a_program_replaces_the_text_of_the_file() {
    let volume = tempdir().unwrap();
    let target = volume.path().join("LEDS.LED");
    write_synced(&target, "#FF0000 1s\nrepeat").unwrap();
    write_synced(&target, "off").unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "off");
}

#[test]
fn a_volume_that_is_gone_is_not_made_again() {
    let mounts = tempdir().unwrap();
    let target = mounts.path().join("SidePulse/LEDS.LED");
    assert!(matches!(
        write_synced(&target, "off"),
        Err(FileError::Failed(_))
    ));
    assert!(!mounts.path().join("SidePulse").exists());
}

#[test]
fn a_refused_write_is_told_apart_from_a_failed_one() {
    let volume = tempdir().unwrap();
    let target = volume.path().join("LEDS.LED");
    fs::write(&target, "off").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(matches!(
        write_synced(&target, "#FF0000"),
        Err(FileError::Denied)
    ));
    assert_eq!(fs::read_to_string(&target).unwrap(), "off");
}

fn battery_threshold(store: &SettingsFile) -> f64 {
    store.load().min_battery_percent
}

#[test]
fn half_written_settings_keep_the_old_values_and_are_never_saved() {
    let home = tempdir().unwrap();
    let path = home.path().join("settings.json");
    let store = SettingsFile::new(path.clone());
    let default = battery_threshold(&store);
    fs::write(
        &path,
        r#"{"sleep_prevention": {"min_battery_percent": 55}}"#,
    )
    .unwrap();
    assert_eq!(battery_threshold(&store), 55.0);
    assert_ne!(default, 55.0);
    for broken in ["", "{\"sleep_prevention\": {\"min", "[]"] {
        fs::write(&path, broken).unwrap();
        assert_eq!(battery_threshold(&store), 55.0);
        assert!(store.save_devices(&[]).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }
    fs::write(&path, "{}").unwrap();
    assert_eq!(battery_threshold(&store), default);
}

#[test]
fn saved_devices_leave_every_other_key_and_the_link_alone() {
    let home = tempdir().unwrap();
    let real = home.path().join("dotfiles/settings.json");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    let device = json!({"id": "a", "name": "A", "path": "/x", "led_display": "agent", "brightness": 16, "note": "mine"});
    let document = json!({"zeta": {"kept": [1, "\u{d55c}"]}, "devices": [device]});
    fs::write(&real, document.to_string()).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    let path = home.path().join("settings.json");
    symlink(&real, &path).unwrap();

    let store = SettingsFile::new(path.clone());
    let mut devices = store.load().devices.clone();
    devices[0].id = "b".into();
    store.save_devices(&devices).unwrap();

    assert!(path.is_symlink());
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved: Value = serde_json::from_str(&fs::read_to_string(&real).unwrap()).unwrap();
    assert_eq!(saved["zeta"], document["zeta"]);
    assert_eq!(saved["devices"][0]["id"], "b");
    assert_eq!(fs::read_dir(real.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_device_that_stays_keeps_its_unknown_keys() {
    let home = tempdir().unwrap();
    let path = home.path().join("settings.json");
    let device = json!({"id": "a", "name": "A", "path": "/x", "led_display": "agent", "brightness": 16, "note": "mine"});
    fs::write(&path, json!({"devices": [device]}).to_string()).unwrap();
    let store = SettingsFile::new(path.clone());
    let mut devices = store.load().devices.clone();
    devices[0].brightness = 32;
    store.save_devices(&devices).unwrap();
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["devices"][0]["note"], "mine");
    assert_eq!(saved["devices"][0]["brightness"], 32);
}

#[test]
fn a_device_that_another_program_uses_is_given_up_after_a_while() {
    let home = tempdir().unwrap();
    let root = Path::new("/dev/sidepulse-usb/Dot-020-007");
    let first = lock_device(home.path(), root).unwrap();
    let started = Instant::now();
    assert!(lock_device(home.path(), root).is_err());
    assert!(started.elapsed() >= Duration::from_secs(2));
    drop(first);
    assert!(lock_device(home.path(), root).is_ok());
}

#[test]
fn settings_that_cannot_be_opened_keep_the_old_values_and_missing_ones_do_not() {
    let home = tempdir().unwrap();
    let path = home.path().join("settings.json");
    let store = SettingsFile::new(path.clone());
    let default = battery_threshold(&store);
    fs::write(
        &path,
        r#"{"sleep_prevention": {"min_battery_percent": 55}}"#,
    )
    .unwrap();
    assert_eq!(battery_threshold(&store), 55.0);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(battery_threshold(&store), 55.0);
    assert!(store.save_devices(&[]).is_err());
    fs::remove_file(&path).unwrap();
    assert_eq!(battery_threshold(&store), default);
}
