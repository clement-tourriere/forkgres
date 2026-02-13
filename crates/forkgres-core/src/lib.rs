pub mod api;
pub mod model;

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_epoch_millis() -> i64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    duration.as_millis() as i64
}
