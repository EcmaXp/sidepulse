//! Battery diagnostics and charger data, independent of any UI toolkit.

use std::io::{self, Cursor};

use plist::{Dictionary, Value};
use serde::Serialize;

use crate::battery::BatteryState;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PdProfile {
    pub voltage: f64,
    pub current: f64,
    pub watts: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BatterySnapshot {
    pub percent: i32,
    pub is_charging: bool,
    pub is_charged: bool,
    pub is_plugged: bool,
    pub battery_present: bool,
    pub voltage: f64,
    pub amperage: f64,
    pub battery_watts: f64,
    pub time_to_full: i64,
    pub time_to_empty: i64,
    pub cycle_count: i64,
    pub temperature_c: Option<f64>,
    pub design_capacity_mah: i64,
    pub max_capacity_mah: i64,
    pub current_capacity_mah: i64,
    pub health_percent: i64,
    pub condition: String,
    pub adapter_connected: bool,
    pub adapter_watts: i64,
    pub adapter_voltage: f64,
    pub adapter_current: f64,
    pub adapter_name: String,
    pub adapter_manufacturer: String,
    pub adapter_model: String,
    pub adapter_serial: String,
    pub adapter_family: String,
    pub pd_profiles: Vec<PdProfile>,
    pub full_charge_watts: f64,
}

impl Default for BatterySnapshot {
    fn default() -> Self {
        Self {
            percent: 0,
            is_charging: false,
            is_charged: false,
            is_plugged: false,
            battery_present: false,
            voltage: 0.0,
            amperage: 0.0,
            battery_watts: 0.0,
            time_to_full: -1,
            time_to_empty: -1,
            cycle_count: -1,
            temperature_c: None,
            design_capacity_mah: -1,
            max_capacity_mah: -1,
            current_capacity_mah: -1,
            health_percent: -1,
            condition: String::new(),
            adapter_connected: false,
            adapter_watts: -1,
            adapter_voltage: 0.0,
            adapter_current: 0.0,
            adapter_name: String::new(),
            adapter_manufacturer: String::new(),
            adapter_model: String::new(),
            adapter_serial: String::new(),
            adapter_family: String::new(),
            pd_profiles: Vec::new(),
            full_charge_watts: 100.0,
        }
    }
}

impl BatterySnapshot {
    pub fn adapter_power(&self) -> f64 {
        if self.adapter_watts > 0 {
            return self.adapter_watts as f64;
        }
        let negotiated = self.adapter_voltage * self.adapter_current;
        if negotiated > 0.0 {
            return negotiated;
        }
        self.pd_profiles
            .iter()
            .map(|profile| profile.watts)
            .fold(0.0, f64::max)
    }

    pub fn charge_speed_ratio(&self) -> f64 {
        if self.full_charge_watts > 0.0 {
            (self.adapter_power() / self.full_charge_watts).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn led_state(&self) -> Option<BatteryState> {
        self.battery_present.then(|| BatteryState {
            percent: self.percent,
            is_plugged: self.is_plugged,
            is_charging: self.is_charging,
            is_charged: self.is_charged,
            adapter_watts: self.adapter_power(),
            full_charge_watts: self.full_charge_watts,
        })
    }

    pub fn legacy_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).expect("battery snapshot serializes");
        let object = value
            .as_object_mut()
            .expect("battery snapshot is an object");
        object.insert("adapter_power".into(), self.adapter_power().into());
        object.insert(
            "charge_speed_ratio".into(),
            self.charge_speed_ratio().into(),
        );
        value
    }
}

pub fn parse_ioreg_battery_plist(
    data: &[u8],
    full_charge_watts: f64,
) -> io::Result<BatterySnapshot> {
    let value = if data.iter().all(u8::is_ascii_whitespace) {
        Value::Array(Vec::new())
    } else {
        Value::from_reader(Cursor::new(data))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
    };
    let battery = value
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(Value::as_dictionary);
    Ok(snapshot_from_properties(battery, full_charge_watts))
}

pub fn missing_battery_key(battery: &Dictionary) -> Option<&'static str> {
    ["CurrentCapacity", "ExternalConnected"]
        .into_iter()
        .find(|key| !battery.contains_key(key))
}

pub fn snapshot_from_properties(
    battery: Option<&Dictionary>,
    full_charge_watts: f64,
) -> BatterySnapshot {
    let mut snapshot = battery.map(snapshot_from_ioreg_props).unwrap_or_default();
    snapshot.full_charge_watts = if full_charge_watts.is_finite() {
        full_charge_watts.max(1.0)
    } else {
        100.0
    };
    snapshot
}

pub fn baseline_from_product(product: &Dictionary) -> f64 {
    let text = |value: &Value| match value {
        Value::Data(data) => String::from_utf8_lossy(data).to_lowercase(),
        Value::String(text) => text.to_lowercase(),
        _ => String::new(),
    };
    let chip = product.get("product-soc-name").map(text);
    let model: Vec<String> = product.values().map(text).collect();
    model_baseline(&model.join(" "), &chip.unwrap_or_default()).unwrap_or(100.0)
}

fn model_baseline(model: &str, chip: &str) -> Option<f64> {
    if model.contains("macbook pro") {
        if model.contains("16-inch") {
            return Some(140.0);
        }
        if model.contains("14-inch") {
            return Some(if chip.contains("pro") || chip.contains("max") {
                96.0
            } else {
                70.0
            });
        }
    }
    None
}

fn snapshot_from_ioreg_props(props: &Dictionary) -> BatterySnapshot {
    let voltage = integer(props.get("Voltage"), 0) as f64 / 1000.0;
    let mut amperage = integer(props.get("Amperage"), 0);
    if amperage == 0 {
        amperage = integer(props.get("InstantAmperage"), 0);
    }
    let amperage = amperage as f64 / 1000.0;
    let raw_max = integer(props.get("AppleRawMaxCapacity"), -1);
    let raw_current = integer(props.get("AppleRawCurrentCapacity"), -1);
    let design = integer(props.get("DesignCapacity"), -1);
    let mut percent = integer(props.get("CurrentCapacity"), 0);
    if !(0..=100).contains(&percent) {
        percent = integer(props.get("StateOfCharge"), 0);
    }
    let temperature = integer(props.get("Temperature"), -1);
    let installed = props
        .get("BatteryInstalled")
        .and_then(Value::as_boolean)
        .unwrap_or(true);
    let mut snapshot = BatterySnapshot {
        percent: percent.clamp(0, 100) as i32,
        is_charging: boolean(props.get("IsCharging")),
        is_charged: boolean(props.get("FullyCharged")),
        is_plugged: boolean(props.get("ExternalConnected")),
        battery_present: installed,
        voltage,
        amperage,
        battery_watts: voltage * amperage,
        time_to_full: integer(props.get("AvgTimeToFull"), -1),
        time_to_empty: integer(props.get("AvgTimeToEmpty"), -1),
        cycle_count: integer(props.get("CycleCount"), -1),
        temperature_c: (temperature >= 0).then_some(temperature as f64 / 100.0),
        design_capacity_mah: design,
        max_capacity_mah: if raw_max > 0 {
            raw_max
        } else {
            integer(props.get("MaxCapacity"), -1)
        },
        current_capacity_mah: if raw_current >= 0 {
            raw_current
        } else {
            integer(props.get("CurrentCapacity"), -1)
        },
        health_percent: if raw_max > 0 && design > 0 {
            (raw_max as f64 / design as f64 * 100.0).round_ties_even() as i64
        } else {
            -1
        },
        condition: if integer(props.get("PermanentFailureStatus"), 0) != 0 {
            "Service Recommended".into()
        } else if installed {
            "Normal".into()
        } else {
            String::new()
        },
        ..Default::default()
    };
    if let Some(details) = props.get("AdapterDetails").and_then(Value::as_dictionary) {
        snapshot.adapter_connected = !details.is_empty();
        snapshot.adapter_watts = integer(details.get("Watts"), -1);
        snapshot.adapter_voltage = integer(
            details
                .get("AdapterVoltage")
                .or_else(|| details.get("Voltage")),
            0,
        ) as f64
            / 1000.0;
        snapshot.adapter_current = integer(details.get("Current"), 0) as f64 / 1000.0;
        snapshot.adapter_name = string(details.get("Name"));
        snapshot.adapter_manufacturer = string(details.get("Manufacturer"));
        snapshot.adapter_model = string(details.get("Model"));
        snapshot.adapter_serial = string(
            details
                .get("SerialString")
                .or_else(|| details.get("SerialNumber")),
        );
        snapshot.adapter_family = adapter_family_name(integer(details.get("FamilyCode"), -1));
        if let Some(menu) = details.get("UsbHvcMenu").and_then(Value::as_array) {
            for entry in menu.iter().filter_map(Value::as_dictionary) {
                let voltage = integer(entry.get("MaxVoltage"), 0) as f64 / 1000.0;
                let current = integer(entry.get("MaxCurrent"), 0) as f64 / 1000.0;
                if voltage > 0.0 && current > 0.0 {
                    snapshot.pd_profiles.push(PdProfile {
                        voltage,
                        current,
                        watts: voltage * current,
                    });
                }
            }
            snapshot
                .pd_profiles
                .sort_by(|left, right| left.watts.total_cmp(&right.watts));
        }
    }
    snapshot
}

fn integer(value: Option<&Value>, default: i64) -> i64 {
    match value {
        Some(Value::Boolean(value)) => i64::from(*value),
        Some(Value::Integer(value)) => value
            .as_signed()
            .or_else(|| {
                value
                    .as_unsigned()
                    .and_then(|value| i64::try_from(value).ok())
            })
            .unwrap_or(default),
        Some(Value::Real(value)) if value.is_finite() => *value as i64,
        _ => default,
    }
}

fn boolean(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_boolean)
        .unwrap_or_else(|| integer(value, 0) != 0)
}

fn string(value: Option<&Value>) -> String {
    value.and_then(Value::as_string).unwrap_or("").to_owned()
}

fn adapter_family_name(code: i64) -> String {
    match code {
        0xe0004000..=0xe0004fff => "USB-C Power Delivery".into(),
        3 => "MagSafe".into(),
        4 => "MagSafe 2".into(),
        0xff00 => "USB-C".into(),
        code if code >= 0 => format!("0x{code:08x}"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charging_diagnostics_match_the_python_snapshot() {
        let snapshot = parse_ioreg_battery_plist(
            include_bytes!("../resources/fixtures/battery-charging.plist"),
            140.0,
        )
        .unwrap();
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../resources/fixtures/battery-charging.expected.json"
        ))
        .unwrap();
        assert_eq!(snapshot.legacy_json(), expected);
        let state = snapshot.led_state().unwrap();
        assert_eq!(state.adapter_watts, 96.0);
        assert_eq!(state.full_charge_watts, 140.0);
    }

    #[test]
    fn absent_battery_and_power_fallbacks_remain_explicit() {
        let empty = parse_ioreg_battery_plist(b"", 140.0).unwrap();
        assert!(!empty.battery_present);
        assert_eq!(empty.full_charge_watts, 140.0);
        assert!(parse_ioreg_battery_plist(b"corrupt plist", 140.0).is_err());
        let missing = parse_ioreg_battery_plist(
            b"<?xml version=\"1.0\"?><plist version=\"1.0\"><array/></plist>",
            100.0,
        )
        .unwrap();
        assert!(missing.led_state().is_none());
        let mut snapshot = BatterySnapshot {
            adapter_voltage: 20.0,
            adapter_current: 3.0,
            pd_profiles: vec![PdProfile {
                voltage: 20.0,
                current: 4.8,
                watts: 96.0,
            }],
            ..Default::default()
        };
        assert_eq!(snapshot.adapter_power(), 60.0);
        snapshot.adapter_voltage = 0.0;
        assert_eq!(snapshot.adapter_power(), 96.0);
    }

    #[test]
    fn a_battery_without_its_level_or_its_charger_is_incomplete() {
        let mut battery = Dictionary::new();
        assert_eq!(missing_battery_key(&battery), Some("CurrentCapacity"));
        battery.insert("CurrentCapacity".into(), Value::Integer(80.into()));
        assert_eq!(missing_battery_key(&battery), Some("ExternalConnected"));
        battery.insert("ExternalConnected".into(), Value::Boolean(true));
        assert_eq!(missing_battery_key(&battery), None);
    }

    #[test]
    fn automatic_charger_baseline_matches_model_rules() {
        let watts = |name: &str, chip: &str| {
            let data = |text: &str| Value::Data(format!("{text}\0").into_bytes());
            let mut product = Dictionary::new();
            product.insert("product-name".into(), data(name));
            product.insert("product-soc-name".into(), data(chip));
            product.insert("allow-hactivation".into(), Value::Integer(1.into()));
            baseline_from_product(&product)
        };
        assert_eq!(watts("MacBook Pro (16-inch, 2024)", "Apple M4 Pro"), 140.0);
        assert_eq!(watts("MacBook Pro (14-inch, 2024)", "Apple M4 Pro"), 96.0);
        assert_eq!(watts("MacBook Pro (14-inch, 2024)", "Apple M4 Max"), 96.0);
        assert_eq!(watts("MacBook Pro (14-inch, 2024)", "Apple M4"), 70.0);
        assert_eq!(watts("MacBook Air (13-inch)", "Apple M4"), 100.0);
        assert_eq!(baseline_from_product(&Dictionary::new()), 100.0);
    }
}
