mod common;

use std::collections::HashMap;
use std::sync::Arc;

use common::desk::{Desk, FakeDot};
use sidepulse::delivery::{Delivery, DeliveryError, deliver};
use sidepulse::devices::Hardware;
use sidepulse_device::usb::DotAddress;

const DOT: DotAddress = DotAddress {
    bus: 20,
    address: 3,
};

fn desk(volumes: &[&str], has_dot: bool) -> Desk {
    let dot = FakeDot {
        version: "1.1.17".into(),
        serial: 1,
        is_legacy: false,
    };
    Desk {
        volumes: volumes
            .iter()
            .map(|name| format!("/mounts/{name}").into())
            .collect(),
        dots: has_dot.then_some((DOT, dot)).into_iter().collect(),
        ..Desk::default()
    }
}

fn delivery(change: impl FnOnce(&mut Delivery)) -> Delivery {
    let mut delivery = Delivery {
        program: "off".into(),
        ..Delivery::default()
    };
    change(&mut delivery);
    delivery
}

fn sent(desk: Desk, delivery: &Delivery) -> (Result<Vec<String>, DeliveryError>, String) {
    let log = Arc::clone(&desk.log);
    let hardware: Arc<dyn Hardware> = Arc::new(desk);
    let result = deliver(delivery, &hardware);
    let log = log.lock().unwrap();
    let writes = log
        .iter()
        .filter(|line| line.starts_with("write ") || line.starts_with("usb"));
    (result, writes.cloned().collect::<Vec<_>>().join("\n"))
}

fn refusal(desk: Desk, delivery: &Delivery) -> String {
    let (result, log) = sent(desk, delivery);
    assert_eq!(log, "");
    match result {
        Err(DeliveryError::Wrong(error)) => error,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_only_device_gets_the_program() {
    let (result, log) = sent(desk(&["SidePulsePro"], false), &delivery(|_| {}));
    assert_eq!(
        result,
        Ok(vec!["wrote: /mounts/SidePulsePro/LEDS.LED".into()])
    );
    assert_eq!(log, "write /mounts/SidePulsePro/LEDS.LED off");
    let (result, log) = sent(desk(&[], true), &delivery(|_| {}));
    assert_eq!(result, Ok(vec![format!("wrote: {}", DOT.selector())]));
    assert_eq!(log, "usb off");
}

#[test]
fn several_devices_need_a_choice() {
    let two = || desk(&["SidePulsePro", "PulseDot"], false);
    let error = refusal(two(), &delivery(|_| {}));
    assert!(
        error.starts_with(
            "More than one destination is available:\n  PulseDot (/mounts/PulseDot)\n"
        )
    );
    let error = refusal(
        two(),
        &delivery(|delivery| delivery.destination = Some("local".into())),
    );
    assert!(error.contains("is ambiguous"));
    let error = refusal(
        two(),
        &delivery(|delivery| delivery.destination = Some("other".into())),
    );
    assert!(error.contains("No destination matches 'other'.\nAvailable destinations:"));
    for name in [
        "pulsedot",
        " PulseDot ",
        "/mounts/PulseDot",
        "/mounts/pulsedot/leds.led",
    ] {
        let named = delivery(|delivery| delivery.destination = Some(name.into()));
        assert_eq!(
            sent(two(), &named).1,
            "write /mounts/PulseDot/LEDS.LED off",
            "{name}"
        );
    }
    let (result, log) = sent(two(), &delivery(|delivery| delivery.sends_to_all = true));
    assert_eq!(result.unwrap().len(), 2);
    assert_eq!(log.lines().count(), 2);
}

#[test]
fn without_a_device_nothing_is_written() {
    let everywhere = delivery(|delivery| delivery.sends_to_all = true);
    for delivery in [delivery(|_| {}), everywhere] {
        assert_eq!(
            refusal(desk(&["Backup"], false), &delivery),
            "No SidePulse destination found."
        );
    }
}

#[test]
fn a_dry_run_names_the_target_and_writes_nothing() {
    let dry = |device: Option<&str>| {
        delivery(|delivery| {
            delivery.is_dry_run = true;
            delivery.device = device.map(str::to_owned);
        })
    };
    let (result, log) = sent(desk(&["SidePulsePro"], false), &dry(None));
    assert_eq!(
        result,
        Ok(vec!["would write: /mounts/SidePulsePro/LEDS.LED".into()])
    );
    assert_eq!(log, "");
    for (device, target) in [
        ("/mounts/x", "/mounts/x/LEDS.LED"),
        ("/mounts/x/leds.led", "/mounts/x/leds.led"),
        (
            "/dev/sidepulse-usb/Dot-020-003",
            "/dev/sidepulse-usb/Dot-020-003",
        ),
    ] {
        let (result, log) = sent(desk(&[], false), &dry(Some(device)));
        assert_eq!(result, Ok(vec![format!("would write: {target}")]));
        assert_eq!(log, "");
    }
}

#[test]
fn a_wrong_program_or_name_is_refused_before_any_device_is_touched() {
    let one = || desk(&["SidePulsePro"], true);
    let long = "x".repeat(600);
    for program in ["", &long] {
        refusal(
            one(),
            &delivery(|delivery| delivery.program = program.into()),
        );
    }
    for (device, file_name) in [
        ("/dev/sidepulse-usb/Dot-1", None),
        ("/dev/sidepulse-usb/Dot-020-003", Some("OTHER.LED")),
        ("/mounts/x", Some("../x")),
        ("/mounts/x", Some(".hidden")),
        ("/mounts/x", Some("")),
    ] {
        refusal(
            one(),
            &delivery(|delivery| {
                delivery.device = Some(device.into());
                delivery.file_name = file_name.map(str::to_owned);
            }),
        );
    }
}

#[test]
fn another_file_name_goes_to_drives_only() {
    let named = delivery(|delivery| {
        delivery.file_name = Some("OTHER.LED".into());
        delivery.sends_to_all = true;
    });
    let (_, log) = sent(desk(&["SidePulsePro"], true), &named);
    assert_eq!(log, "write /mounts/SidePulsePro/OTHER.LED off");
}

#[test]
fn one_failure_does_not_stop_the_other_devices() {
    let desk = Desk {
        is_read_only: true,
        volume_dots: HashMap::new(),
        ..desk(&["SidePulsePro"], true)
    };
    let (result, log) = sent(desk, &delivery(|delivery| delivery.sends_to_all = true));
    let Err(DeliveryError::Failed { written, errors }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(written, [format!("wrote: {}", DOT.selector())]);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with("/mounts/SidePulsePro/LEDS.LED: "));
    assert_eq!(log, "usb off");
}
