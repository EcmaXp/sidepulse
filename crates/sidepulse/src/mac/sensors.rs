use std::ptr;
use std::ptr::NonNull;
use std::sync::OnceLock;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayIsActive, CGDisplayIsBuiltin, CGError, CGGetOnlineDisplayList,
};
use objc2_io_kit::IOPMCopyAssertionsStatus;
use sidepulse_core::MacSleepSnapshot;
use sidepulse_device::battery_diagnostics::{
    BatterySnapshot, baseline_from_product, missing_battery_key, snapshot_from_properties,
};

use super::registry;
use super::smc::Thermometer;
use crate::runtime::{Sensors, SleepReading, Temperatures};

const MAX_DISPLAYS: usize = 32;

#[derive(Default)]
pub struct MacSensors {
    thermometer: Thermometer,
}

fn default_full_charge_watts() -> f64 {
    static WATTS: OnceLock<f64> = OnceLock::new();
    *WATTS.get_or_init(|| baseline_from_product(&registry::product().unwrap_or_default()))
}

fn assertion_levels() -> Result<CFRetained<CFDictionary<CFString, CFType>>, String> {
    let mut levels: *const CFDictionary = ptr::null();
    let error = unsafe { IOPMCopyAssertionsStatus(&raw mut levels) };
    NonNull::new(levels.cast_mut())
        .filter(|_| error == 0)
        .map(|levels| unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(levels)) })
        .ok_or_else(|| format!("power assertions: IOKit error {error:#x}"))
}

impl Sensors for MacSensors {
    fn battery(&mut self, full_charge_watts: Option<f64>) -> Result<BatterySnapshot, String> {
        let watts = full_charge_watts.unwrap_or_else(default_full_charge_watts);
        let properties = match registry::service(c"AppleSmartBattery") {
            Some(battery) => Some(registry::properties(&battery)?),
            None => None,
        };
        if let Some(key) = properties.as_ref().and_then(missing_battery_key) {
            return Err(format!("AppleSmartBattery lacks {key}"));
        }
        Ok(snapshot_from_properties(properties.as_ref(), watts))
    }

    fn is_lid_closed(&mut self) -> Result<Option<bool>, String> {
        registry::flag(c"IOPMrootDomain", "AppleClamshellState")
    }

    fn is_external_display_active(&mut self) -> Option<bool> {
        let mut displays: [CGDirectDisplayID; MAX_DISPLAYS] = [0; MAX_DISPLAYS];
        let mut count = 0;
        let error = unsafe {
            CGGetOnlineDisplayList(MAX_DISPLAYS as u32, displays.as_mut_ptr(), &raw mut count)
        };
        if error != CGError::Success {
            return None;
        }
        let online = displays.get(..count as usize)?;
        Some(
            online
                .iter()
                .any(|display| !CGDisplayIsBuiltin(*display) && CGDisplayIsActive(*display)),
        )
    }

    fn sleep(&mut self) -> SleepReading {
        let mut errors = Vec::new();
        let sleep_disabled =
            registry::flag(c"IOPMrootDomain", "SleepDisabled").unwrap_or_else(|error| {
                errors.push(format!("SleepDisabled: {error}"));
                None
            });
        let levels = assertion_levels().map_err(|error| errors.push(error)).ok();
        let is_on = |kind: &str| {
            let level = levels.as_ref()?.get(&CFString::from_str(kind))?;
            Some(level.downcast_ref::<CFNumber>()?.as_i32()? > 0)
        };
        SleepReading {
            state: MacSleepSnapshot {
                sleep_disabled,
                prevent_system_sleep: is_on("PreventSystemSleep"),
                prevent_user_idle_system_sleep: is_on("PreventUserIdleSystemSleep"),
                prevent_user_idle_display_sleep: is_on("PreventUserIdleDisplaySleep"),
                user_is_active: is_on("UserIsActive"),
            },
            error: (!errors.is_empty()).then(|| errors.join("; ")),
        }
    }

    fn temperatures(&mut self) -> Temperatures {
        self.thermometer.read()
    }
}
