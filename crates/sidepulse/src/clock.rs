use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sidepulse_core::Moment;

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn now() -> Moment {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Moment {
        unix_ms: u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX),
        monotonic: STARTED.elapsed(),
    }
}
