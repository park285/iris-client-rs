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
    IRIS_TIMESTAMP, ParsedAuthority, SIGNATURE_VERSION_V3, Signer, WebhookTranscript, header_text,
    normalize_message_id, parse_authority, sha256_hex_into,
};
use crate::request_target::canonical_target;

const NANOS_PER_MILLI: i128 = 1_000_000;
const MAX_SCAN_HEADERS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeaderError {
    UnknownVersion,
    MalformedVersion,
    Invalid,
}

fn single_value<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a HeaderValue> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => Some(value),
        _ => None,
    }
}

fn signature_version(value: Option<&HeaderValue>) -> Result<(), HeaderError> {
    let value = value.ok_or(HeaderError::MalformedVersion)?;
    let bytes = value.as_bytes();
    if bytes.eq_ignore_ascii_case(SIGNATURE_VERSION_V3.as_bytes()) {
        return Ok(());
    }
    let padded = match header_text(value) {
        Some(text) => text.trim() != text,
        None => bytes.trim_ascii() != bytes,
    };
    if bytes.is_empty() || padded {
        Err(HeaderError::MalformedVersion)
    } else {
        Err(HeaderError::UnknownVersion)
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

fn check_version_by_name(headers: &HeaderMap) -> Result<(), HeaderError> {
    signature_version(single_value(headers, &IRIS_SIGNATURE_VERSION)).map_err(|error| {
        if has_signature_headers(headers) {
            error
        } else {
            HeaderError::Invalid
        }
    })
}

#[derive(Default)]
struct SignatureHeaders<'a> {
    timestamp: Option<&'a HeaderValue>,
    signature: Option<&'a HeaderValue>,
    nonce: Option<&'a HeaderValue>,
    body_sha256: Option<&'a HeaderValue>,
    message_id: Option<&'a HeaderValue>,
}

impl<'a> SignatureHeaders<'a> {
    fn read(headers: &'a HeaderMap) -> Result<Self, HeaderError> {
        if headers.len() > MAX_SCAN_HEADERS {
            return Self::by_name(headers);
        }
        let mut fields = Self::default();
        let mut version = None;
        for (name, value) in headers {
            let slot = match name.as_str() {
                s if s == IRIS_SIGNATURE_VERSION.as_str() => &mut version,
                s if s == IRIS_TIMESTAMP.as_str() => &mut fields.timestamp,
                s if s == IRIS_SIGNATURE.as_str() => &mut fields.signature,
                s if s == IRIS_NONCE.as_str() => &mut fields.nonce,
                s if s == IRIS_BODY_SHA256.as_str() => &mut fields.body_sha256,
                s if s == IRIS_MESSAGE_ID.as_str() => &mut fields.message_id,
                _ => continue,
            };
            if slot.replace(value).is_some() {
                check_version_by_name(headers)?;
                return Err(HeaderError::Invalid);
            }
        }
        if version.is_none_or(HeaderValue::is_empty)
            && [
                fields.timestamp,
                fields.signature,
                fields.nonce,
                fields.body_sha256,
            ]
            .into_iter()
            .flatten()
            .all(HeaderValue::is_empty)
        {
            return Err(HeaderError::Invalid);
        }
        signature_version(version)?;
        Ok(fields)
    }

    fn by_name(headers: &'a HeaderMap) -> Result<Self, HeaderError> {
        check_version_by_name(headers)?;
        Ok(Self {
            timestamp: single_value(headers, &IRIS_TIMESTAMP),
            signature: single_value(headers, &IRIS_SIGNATURE),
            nonce: single_value(headers, &IRIS_NONCE),
            body_sha256: single_value(headers, &IRIS_BODY_SHA256),
            message_id: single_value(headers, &IRIS_MESSAGE_ID),
        })
    }
}

fn signed_text(value: Option<&HeaderValue>) -> Result<&str, HeaderError> {
    value
        .and_then(header_text)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or(HeaderError::Invalid)
}

fn message_id_header(value: Option<&HeaderValue>) -> Option<&str> {
    value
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

fn request_authority<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<ParsedAuthority<'a>> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next();
    if hosts.next().is_some() {
        return None;
    }
    let host = match host {
        Some(value) => Some(header_text(value)?),
        None => None,
    };
    let Some(raw) = uri.authority().map(Authority::as_str) else {
        return parse_authority(host?).ok();
    };
    let authority = parse_authority(raw).ok()?;
    if let Some(host) = host
        && !host.is_empty()
        && host != raw
        && parse_authority(host).ok()? != authority
    {
        return None;
    }
    Some(authority)
}

pub(super) struct VerifiedHeaders<'a, 'k> {
    pub(super) message_id: &'a str,
    pub(super) nonce_key: Cow<'k, str>,
    body_sha256: &'a str,
}

impl<'a, 'k> VerifiedHeaders<'a, 'k> {
    pub(super) fn verify(
        parts: &'a Parts,
        signer: &Signer,
        replay_window: Duration,
        nonce_storage: &'k mut [u8],
    ) -> Result<Self, HeaderError> {
        let headers = &parts.headers;
        let fields = SignatureHeaders::read(headers)?;
        let timestamp = signed_text(fields.timestamp)?;
        let signature = signed_text(fields.signature)?;
        if signature.len() != 64 {
            return Err(HeaderError::Invalid);
        }
        let nonce = signed_text(fields.nonce)?;
        let body_sha256 = signed_text(fields.body_sha256)?;
        if !timestamp_within_replay_window(timestamp, replay_window, SystemTime::now()) {
            return Err(HeaderError::Invalid);
        }
        let message_id = message_id_header(fields.message_id).ok_or(HeaderError::Invalid)?;
        let authority = request_authority(&parts.uri, headers).ok_or(HeaderError::Invalid)?;
        let target = canonical_target(
            parts
                .uri
                .path_and_query()
                .map_or("/", |value| value.as_str()),
        )
        .map_err(|_| HeaderError::Invalid)?;
        let nonce_key = WebhookTranscript {
            authority,
            method: parts.method.as_str(),
            target: &target,
            timestamp,
            nonce,
            message_id,
            body_sha256,
        }
        .verified_nonce_key(signer, signature, nonce_storage)
        .ok_or(HeaderError::Invalid)?;
        Ok(Self {
            message_id,
            nonce_key,
            body_sha256,
        })
    }

    pub(super) fn matches_body(&self, body: &[u8]) -> bool {
        let mut buffer = [0; 64];
        let digest = sha256_hex_into(body, &mut buffer);
        verify_slices_are_equal(self.body_sha256.as_bytes(), digest.as_bytes()).is_ok()
    }
}
