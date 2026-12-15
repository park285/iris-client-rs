#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::constant_time::verify_slices_are_equal;
use http::request::Parts;
use http::uri::Authority;
use http::{HeaderMap, HeaderName, HeaderValue, Uri, header};

use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE, IRIS_SIGNATURE_VERSION,
    IRIS_TIMESTAMP, SIGNATURE_VERSION_V3, Signer, WebhookTranscript, normalize_message_id,
    same_authority, sha256_hex,
};
use crate::request_target::canonical_target;

const NANOS_PER_MILLI: i128 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SignatureVersion {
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

fn signature_version(headers: &HeaderMap) -> SignatureVersion {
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

fn has_signature_headers(headers: &HeaderMap) -> bool {
    [
        &IRIS_TIMESTAMP,
        &IRIS_NONCE,
        &IRIS_SIGNATURE,
        &IRIS_BODY_SHA256,
        &IRIS_SIGNATURE_VERSION,
    ]
    .into_iter()
    .any(|name| headers.get_all(name).iter().any(|value| !value.is_empty()))
}

fn unique_value<'a>(headers: &'a HeaderMap, name: &HeaderName) -> &'a str {
    single_value(headers, name)
        .and_then(header_text)
        .map_or("", str::trim)
}

fn message_id_header(headers: &HeaderMap) -> Option<&str> {
    single_value(headers, &IRIS_MESSAGE_ID)
        .and_then(header_text)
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

fn timestamp_within_replay_window(timestamp: &str, window: Duration, now: SystemTime) -> bool {
    let Ok(millis) = timestamp.parse::<i64>() else {
        return false;
    };
    let signed = i128::from(millis) * NANOS_PER_MILLI;
    let now = signed_nanos(now);
    let window = i128::try_from(window.as_nanos()).unwrap_or(i128::MAX);
    signed >= now.saturating_sub(window) && signed <= now.saturating_add(window)
}

fn request_authority<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<&'a str> {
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
        Some(host) if !host.is_empty() && !same_authority(authority, host) => None,
        _ => Some(authority),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeaderError {
    UnknownVersion,
    MalformedVersion,
    Invalid,
}

fn check_version(headers: &HeaderMap) -> Result<(), HeaderError> {
    if !has_signature_headers(headers) {
        return Err(HeaderError::Invalid);
    }
    match signature_version(headers) {
        SignatureVersion::Unknown => Err(HeaderError::UnknownVersion),
        SignatureVersion::Malformed => Err(HeaderError::MalformedVersion),
        SignatureVersion::Accepted => Ok(()),
    }
}

pub(super) struct VerifiedHeaders<'a> {
    pub(super) message_id: &'a str,
    method: &'a str,
    timestamp: &'a str,
    nonce: &'a str,
    body_sha256: &'a str,
    target: Cow<'a, str>,
}

impl<'a> VerifiedHeaders<'a> {
    pub(super) fn verify(
        parts: &'a Parts,
        signer: &Signer,
        replay_window: Duration,
    ) -> Result<Self, HeaderError> {
        let headers = &parts.headers;
        check_version(headers)?;
        let timestamp = unique_value(headers, &IRIS_TIMESTAMP);
        let nonce = unique_value(headers, &IRIS_NONCE);
        let signature = unique_value(headers, &IRIS_SIGNATURE);
        let body_sha256 = unique_value(headers, &IRIS_BODY_SHA256);
        if [timestamp, nonce, signature, body_sha256]
            .into_iter()
            .any(str::is_empty)
            || !timestamp_within_replay_window(timestamp, replay_window, SystemTime::now())
        {
            return Err(HeaderError::Invalid);
        }
        let message_id = message_id_header(headers).ok_or(HeaderError::Invalid)?;
        let authority = request_authority(&parts.uri, headers).ok_or(HeaderError::Invalid)?;
        let target = canonical_target(
            parts
                .uri
                .path_and_query()
                .map_or("/", |value| value.as_str()),
        )
        .map_err(|_| HeaderError::Invalid)?;
        let method = parts.method.as_str();
        let expected = WebhookTranscript {
            authority,
            method,
            target: &target,
            timestamp,
            nonce,
            message_id,
            body_sha256,
        }
        .sign(signer)
        .map_err(|_| HeaderError::Invalid)?;
        verify_slices_are_equal(signature.as_bytes(), expected.as_bytes())
            .map_err(|_| HeaderError::Invalid)?;
        Ok(Self {
            message_id,
            method,
            timestamp,
            nonce,
            body_sha256,
            target,
        })
    }

    pub(super) fn matches_body(&self, body: &[u8]) -> bool {
        verify_slices_are_equal(self.body_sha256.as_bytes(), sha256_hex(body).as_bytes()).is_ok()
    }

    pub(super) fn nonce_key(&self) -> String {
        let parts = [self.target.as_ref(), self.timestamp, self.nonce];
        let mut key = String::with_capacity(
            self.method.len() + parts.iter().map(|part| part.len() + 1).sum::<usize>(),
        );
        key.push_str(self.method);
        key.make_ascii_uppercase();
        for part in parts {
            key.push('\n');
            key.push_str(part);
        }
        key
    }
}
