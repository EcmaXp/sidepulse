use std::path::Path;
use std::sync::Arc;

use sidepulse_core::casefolded;
use sidepulse_device::usb::DotAddress;
use sidepulse_device::{DEFAULT_FILE_NAME, normalize_led_text, validate_led_text};

use crate::devices::{Hardware, Leds, find_devices};
use crate::outputs::{Device, LedWriter};
use crate::stop::StopFlag;

#[derive(Debug, Clone, Default)]
pub struct Delivery {
    pub program: String,
    pub device: Option<String>,
    pub destination: Option<String>,
    pub sends_to_all: bool,
    pub file_name: Option<String>,
    pub is_dry_run: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DeliveryError {
    Wrong(String),
    Failed {
        written: Vec<String>,
        errors: Vec<String>,
    },
}

fn wrong<T>(message: impl Into<String>) -> Result<T, DeliveryError> {
    Err(DeliveryError::Wrong(message.into()))
}

fn name_of(device: &Device) -> &str {
    let name = Path::new(&device.root).file_name();
    name.and_then(|name| name.to_str()).unwrap_or(&device.root)
}

fn listed(devices: &[&Device]) -> String {
    let lines: Vec<String> = devices
        .iter()
        .map(|device| format!("  {} ({})", name_of(device), device.root))
        .collect();
    lines.join("\n")
}

fn chosen<'a>(
    delivery: &Delivery,
    devices: &'a [Device],
) -> Result<Vec<&'a Device>, DeliveryError> {
    let is_usual = is_usual_name(delivery.file_name.as_deref());
    let all: Vec<&Device> = devices
        .iter()
        .filter(|device| is_usual || !DotAddress::is_selector(&device.root))
        .collect();
    if all.is_empty() {
        return wrong("No SidePulse destination found.");
    }
    if delivery.sends_to_all {
        return Ok(all);
    }
    let requested = delivery.destination.as_deref();
    let Some(requested) = requested.filter(|name| !name.is_empty()) else {
        if all.len() > 1 {
            return wrong(format!(
                "More than one destination is available:\n{}\nChoose one with --to, or use --all.",
                listed(&all)
            ));
        }
        return Ok(all);
    };
    let query = casefolded(requested.trim());
    let matches: Vec<&Device> = all
        .iter()
        .copied()
        .filter(|device| {
            let names = [name_of(device), &device.root, &device.target];
            query == "local" || names.iter().any(|name| casefolded(name) == query)
        })
        .collect();
    match matches.len() {
        0 => wrong(format!(
            "No destination matches '{requested}'.\nAvailable destinations:\n{}",
            listed(&all)
        )),
        1 => Ok(matches),
        _ => wrong(format!(
            "Destination '{requested}' is ambiguous:\n{}\nUse its ID with --to.",
            listed(&matches)
        )),
    }
}

fn is_usual_name(file_name: Option<&str>) -> bool {
    file_name.is_none_or(|name| name.eq_ignore_ascii_case(DEFAULT_FILE_NAME))
}

fn target_in(root: &str, file_name: Option<&str>) -> Result<String, DeliveryError> {
    if DotAddress::is_selector(root) {
        if DotAddress::parse(root).is_none() {
            return wrong("Invalid USB Dot selector. Use /dev/sidepulse-usb/Dot-BBB-AAA.");
        }
        if !is_usual_name(file_name) {
            return wrong("USB control supports live LEDS.LED programs only.");
        }
        return Ok(root.to_owned());
    }
    let file_name = file_name.unwrap_or(DEFAULT_FILE_NAME);
    if file_name.is_empty() || file_name.contains('/') || file_name.starts_with('.') {
        return wrong("The file name must name a file in the device folder.");
    }
    let path = Path::new(root);
    let names_file = path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(DEFAULT_FILE_NAME));
    let target = if names_file {
        path.to_path_buf()
    } else {
        path.join(file_name)
    };
    Ok(target.to_string_lossy().into_owned())
}

pub fn deliver(
    delivery: &Delivery,
    hardware: &Arc<dyn Hardware>,
) -> Result<Vec<String>, DeliveryError> {
    let program = normalize_led_text(&delivery.program);
    if let Err(error) = validate_led_text(&program) {
        return wrong(error.to_string());
    }
    let file_name = delivery.file_name.as_deref();
    let targets = match &delivery.device {
        Some(device) => vec![target_in(device, file_name)?],
        None => {
            let devices = find_devices(hardware.as_ref(), &StopFlag::default());
            chosen(delivery, &devices)?
                .into_iter()
                .map(|device| target_in(&device.root, file_name))
                .collect::<Result<_, _>>()?
        }
    };
    if delivery.is_dry_run {
        let lines = targets
            .iter()
            .map(|target| format!("would write: {target}"));
        return Ok(lines.collect());
    }
    let mut leds = Leds::new(Arc::clone(hardware));
    let (mut written, mut errors) = (Vec::new(), Vec::new());
    for target in targets {
        match leds.write(&program, &target) {
            Ok(target) => written.push(format!("wrote: {target}")),
            Err(error) => errors.push(format!("{target}: {error}")),
        }
    }
    if errors.is_empty() {
        Ok(written)
    } else {
        Err(DeliveryError::Failed { written, errors })
    }
}
