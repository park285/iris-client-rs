#[cfg(test)]
mod tests;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::uri::{Authority, PathAndQuery};
use http::{HeaderMap, HeaderName, HeaderValue, Uri, Version, header};

use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE, IRIS_SIGNATURE_VERSION,
    IRIS_TIMESTAMP, SIGNATURE_VERSION_V3, normalize_message_id, same_authority,
};

const NANOS_PER_MILLI: i128 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SignatureVersion {
    Accepted,
    Unknown,
    Malformed,
}

pub(super) fn header_text(value: &HeaderValue) -> Option<&str> {
    std::str::from_utf8(value.as_bytes()).ok()
}

fn single_value<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a HeaderValue> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => Some(value),
        _ => None,
    }
}

pub(super) fn signature_version(headers: &HeaderMap) -> SignatureVersion {
    let Some(value) = single_value(headers, &IRIS_SIGNATURE_VERSION) else {
        return SignatureVersion::Malformed;
    };
    let bytes = value.as_bytes();
    let padded = match header_text(value) {
        Some(text) => text.trim() != text,
        None => bytes.trim_ascii() != bytes,
    };
    if bytes.is_empty() || padded {
        return SignatureVersion::Malformed;
    }
    if bytes.eq_ignore_ascii_case(SIGNATURE_VERSION_V3.as_bytes()) {
        SignatureVersion::Accepted
    } else {
        SignatureVersion::Unknown
    }
}

pub(super) fn has_signature_headers(headers: &HeaderMap) -> bool {
    [
        &IRIS_TIMESTAMP,
        &IRIS_NONCE,
        &IRIS_SIGNATURE,
        &IRIS_BODY_SHA256,
        &IRIS_SIGNATURE_VERSION,
    ]
    .into_iter()
    .any(|name| headers.get(name).is_some_and(|value| !value.is_empty()))
}

pub(super) fn unique_value<'a>(headers: &'a HeaderMap, name: &HeaderName) -> &'a str {
    single_value(headers, name)
        .and_then(header_text)
        .map_or("", str::trim)
}

pub(super) fn message_id_header(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(&IRIS_MESSAGE_ID).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    header_text(value)
        .and_then(normalize_message_id)
        .filter(|id| !id.is_empty())
}

fn signed_nanos(time: SystemTime) -> i128 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i128::try_from(after.as_nanos()).unwrap_or(i128::MAX),
        Err(before) => {
            i128::try_from(before.duration().as_nanos()).map_or(i128::MIN, |nanos| -nanos)
        }
    }
}

pub(super) fn timestamp_within_replay_window(
    timestamp: &str,
    window: Duration,
    now: SystemTime,
) -> bool {
    let Ok(millis) = timestamp.parse::<i64>() else {
        return false;
    };
    let signed = i128::from(millis) * NANOS_PER_MILLI;
    let now = signed_nanos(now);
    let window = i128::try_from(window.as_nanos()).unwrap_or(i128::MAX);
    signed >= now.saturating_sub(window) && signed <= now.saturating_add(window)
}

pub(super) fn request_target(uri: &Uri) -> &str {
    uri.path_and_query().map_or("/", PathAndQuery::as_str)
}

pub(super) fn request_authority<'a>(
    uri: &'a Uri,
    version: Version,
    headers: &'a HeaderMap,
) -> Option<&'a str> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next();
    if hosts.next().is_some() {
        return None;
    }
    let host = match host {
        Some(value) => Some(header_text(value)?),
        None => None,
    };
    let Some(authority) = uri.authority().map(Authority::as_str) else {
        return host;
    };
    match host {
        Some(host)
            if !host.is_empty()
                && version >= Version::HTTP_2
                && !same_authority(authority, host) =>
        {
            None
        }
        _ => Some(authority),
    }
}
