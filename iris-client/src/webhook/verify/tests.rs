use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, HeaderValue, Version};

use super::{
    SignatureVersion, has_signature_headers, message_id_header, request_authority,
    signature_version, timestamp_within_replay_window, unique_value,
};
use crate::hmac::{IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE, IRIS_SIGNATURE_VERSION};

type VersionCase<'a> = (&'a [u8], SignatureVersion);
type MessageIdCase<'a> = (&'a [u8], Option<&'a str>);

fn headers(name: &http::HeaderName, values: &[&[u8]]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for value in values {
        headers.append(name, HeaderValue::from_bytes(value).expect("header value"));
    }
    headers
}

#[test]
fn signature_version_classifies_fixed_versions() {
    let cases: [VersionCase<'_>; 8] = [
        (b"v3", SignatureVersion::Accepted),
        (b"V3", SignatureVersion::Accepted),
        (b"v2", SignatureVersion::Unknown),
        (b"", SignatureVersion::Malformed),
        (b" v3", SignatureVersion::Malformed),
        (b"v3\t", SignatureVersion::Malformed),
        (b"v3,v3", SignatureVersion::Unknown),
        (b"v99", SignatureVersion::Unknown),
    ];
    for (value, expected) in cases {
        assert_eq!(
            signature_version(&headers(&IRIS_SIGNATURE_VERSION, &[value])),
            expected,
            "{value:?}"
        );
        let doubled = headers(&IRIS_SIGNATURE_VERSION, &[value, b"v3"]);
        assert_eq!(
            signature_version(&doubled),
            SignatureVersion::Malformed,
            "{value:?}"
        );
    }
    assert_eq!(
        signature_version(&HeaderMap::new()),
        SignatureVersion::Malformed
    );
    let obs_text = headers(&IRIS_SIGNATURE_VERSION, &[b"v3\xff"]);
    assert_eq!(signature_version(&obs_text), SignatureVersion::Unknown);
}

#[test]
fn message_id_header_requires_one_canonical_value() {
    let at_limit = "a".repeat(256);
    let over_limit = "a".repeat(257);
    let cases: [MessageIdCase<'_>; 7] = [
        (b"", None),
        (b" \t", None),
        (
            "\u{2003}room:42/message_8.1-3\t".as_bytes(),
            Some("room:42/message_8.1-3"),
        ),
        (at_limit.as_bytes(), Some(at_limit.as_str())),
        (over_limit.as_bytes(), None),
        (b"a,b", None),
        (b"\xff", None),
    ];
    for (value, expected) in cases {
        let single = headers(&IRIS_MESSAGE_ID, &[value]);
        assert_eq!(message_id_header(&single), expected, "{value:?}");
        let doubled = headers(&IRIS_MESSAGE_ID, &[value, value]);
        assert_eq!(message_id_header(&doubled), None, "{value:?}");
    }
    assert_eq!(message_id_header(&HeaderMap::new()), None);
}

#[test]
fn signature_headers_are_detected_by_non_empty_first_value() {
    assert!(!has_signature_headers(&HeaderMap::new()));
    assert!(!has_signature_headers(&headers(&IRIS_NONCE, &[b""])));
    assert!(has_signature_headers(&headers(&IRIS_NONCE, &[b"n"])));
    assert!(has_signature_headers(&headers(
        &IRIS_SIGNATURE_VERSION,
        &[b"v9"]
    )));
    assert!(!has_signature_headers(&headers(&IRIS_MESSAGE_ID, &[b"id"])));
}

#[test]
fn signed_headers_and_host_must_not_repeat() {
    let single = headers(&IRIS_SIGNATURE, &[b" sig "]);
    let repeated = headers(&IRIS_SIGNATURE, &[b"sig", b"forged"]);
    assert_eq!(
        (
            unique_value(&single, &IRIS_SIGNATURE),
            unique_value(&repeated, &IRIS_SIGNATURE)
        ),
        ("sig", "")
    );
    let origin_form: http::Uri = "/webhook".parse().expect("uri");
    let absolute: http::Uri = "http://iris.test/webhook".parse().expect("uri");
    let one_host = headers(&http::header::HOST, &[b"bot.test"]);
    let two_hosts = headers(&http::header::HOST, &[b"bot.test", b"evil.test"]);
    assert_eq!(
        [
            request_authority(&origin_form, Version::HTTP_11, &one_host),
            request_authority(&origin_form, Version::HTTP_11, &two_hosts),
            request_authority(&absolute, Version::HTTP_11, &two_hosts),
            request_authority(&absolute, Version::HTTP_3, &two_hosts),
        ],
        [Some("bot.test"), None, None, None]
    );
}

#[test]
fn authority_and_host_must_agree_above_http_1() {
    let authority: http::Uri = "https://iris.test/webhook".parse().expect("uri");
    let host = |value: &'static [u8]| headers(&http::header::HOST, &[value]);
    let (other, same, cased, empty) = (
        host(b"evil.test"),
        host(b"iris.test"),
        host(b"IRIS.test"),
        host(b""),
    );
    assert_eq!(
        [
            request_authority(&authority, Version::HTTP_3, &other),
            request_authority(&authority, Version::HTTP_2, &other),
            request_authority(&authority, Version::HTTP_3, &same),
            request_authority(&authority, Version::HTTP_3, &cased),
            request_authority(&authority, Version::HTTP_3, &HeaderMap::new()),
            request_authority(&authority, Version::HTTP_3, &empty),
            request_authority(&authority, Version::HTTP_11, &other),
        ],
        [
            None,
            None,
            Some("iris.test"),
            Some("iris.test"),
            Some("iris.test"),
            Some("iris.test"),
            Some("iris.test"),
        ]
    );
}

const NOW_MS: i64 = 1_787_000_000_000;
const WINDOW: Duration = Duration::from_mins(5);
const WINDOW_MS: i64 = 300_000;

fn at_millis(millis: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(millis.unsigned_abs())
}

#[test]
fn replay_window_bounds_are_inclusive_and_overflow_safe() {
    let now = at_millis(NOW_MS);
    let cases = [
        (NOW_MS.to_string(), true),
        ((NOW_MS - WINDOW_MS).to_string(), true),
        ((NOW_MS + WINDOW_MS).to_string(), true),
        ((NOW_MS - WINDOW_MS - 1).to_string(), false),
        ((NOW_MS + WINDOW_MS + 1).to_string(), false),
        ("1800000000000".to_owned(), false),
        ("9999999999999".to_owned(), false),
        ("99999999999999".to_owned(), false),
        ((NOW_MS + 9_223_372_036_854).to_string(), false),
        (i64::MAX.to_string(), false),
        ((NOW_MS - 9_223_372_036_854).to_string(), false),
        (i64::MIN.to_string(), false),
    ];
    for (timestamp, expected) in cases {
        assert_eq!(
            timestamp_within_replay_window(&timestamp, WINDOW, now),
            expected,
            "{timestamp}"
        );
    }
}

#[test]
fn replay_window_keeps_sub_millisecond_boundary() {
    let now = at_millis(NOW_MS) + Duration::from_micros(500);
    let cases = [
        (NOW_MS - WINDOW_MS, false),
        (NOW_MS - WINDOW_MS + 1, true),
        (NOW_MS + WINDOW_MS, true),
        (NOW_MS + WINDOW_MS + 1, false),
    ];
    for (timestamp, expected) in cases {
        assert_eq!(
            timestamp_within_replay_window(&timestamp.to_string(), WINDOW, now),
            expected,
            "{timestamp}"
        );
    }
}

#[test]
fn replay_window_rejects_unparsable_timestamps() {
    let now = at_millis(NOW_MS);
    for timestamp in [
        "",
        " ",
        "abc",
        "1787000000000.0",
        "+1787000000000 ",
        "0x1",
        "99999999999999999999999999",
    ] {
        assert!(
            !timestamp_within_replay_window(timestamp, WINDOW, now),
            "{timestamp:?}"
        );
    }
}
