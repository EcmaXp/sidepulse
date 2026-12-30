use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, Timelike};
use sidepulse_core::Moment;

use crate::outputs::Now;
use crate::settings::LocalTime;

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn moment() -> Moment {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Moment {
        unix_ms: u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX),
        monotonic: STARTED.elapsed(),
    }
}

pub fn now() -> Now {
    let moment = moment();
    let local = Local::now();
    let minute = local.hour() * 60 + local.minute();
    Now {
        monotonic: moment.monotonic,
        unix_ms: moment.unix_ms,
        local: LocalTime {
            weekday: u8::try_from(local.weekday().num_days_from_monday()).unwrap_or(0),
            minute: u16::try_from(minute).unwrap_or(0),
        },
    }
}
