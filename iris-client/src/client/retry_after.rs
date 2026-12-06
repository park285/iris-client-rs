#[cfg(test)]
mod tests;

use std::time::{Duration, SystemTime};

pub const MAX_RETRY_AFTER: Duration = Duration::from_nanos(i64::MAX as u64);

pub fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    let delay = if let Ok(seconds) = value.parse::<i64>() {
        Duration::from_secs(u64::try_from(seconds).ok()?)
    } else if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        MAX_RETRY_AFTER
    } else {
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .ok()?
    };
    (!delay.is_zero()).then(|| delay.min(MAX_RETRY_AFTER))
}
