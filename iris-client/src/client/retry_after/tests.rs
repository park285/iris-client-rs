use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{MAX_RETRY_AFTER, parse_retry_after};

fn june_eighth() -> SystemTime {
    httpdate::parse_http_date("Mon, 08 Jun 2026 00:00:00 GMT").expect("fixed date")
}

#[test]
fn retry_after_reads_seconds_and_saturates_overflow() {
    assert_eq!(
        parse_retry_after("3", UNIX_EPOCH),
        Some(Duration::from_secs(3))
    );
    assert_eq!(
        parse_retry_after(" 3 ", UNIX_EPOCH),
        Some(Duration::from_secs(3))
    );
    for overflow in [
        "9223372036854775807",
        "9223372036854775808",
        "99999999999999999999999",
    ] {
        assert_eq!(
            parse_retry_after(overflow, UNIX_EPOCH),
            Some(MAX_RETRY_AFTER),
            "{overflow}"
        );
    }
}

#[test]
fn retry_after_reads_http_dates() {
    let now = june_eighth();
    let value = httpdate::fmt_http_date(now + Duration::from_secs(2));
    assert_eq!(parse_retry_after(&value, now), Some(Duration::from_secs(2)));
    assert_eq!(
        parse_retry_after("Fri, 31 Dec 9999 23:59:59 GMT", now),
        Some(MAX_RETRY_AFTER)
    );
}

#[test]
fn retry_after_ignores_invalid_and_past_values() {
    let now = june_eighth();
    for value in [
        "",
        "-1",
        "0",
        "garbage",
        "Sun, 07 Jun 2026 23:59:59 UTC",
        "Sun, 07 Jun 2026 23:59:59 GMT",
    ] {
        assert_eq!(parse_retry_after(value, now), None, "{value}");
    }
}
