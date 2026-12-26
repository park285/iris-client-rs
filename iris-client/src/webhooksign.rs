#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt::NumBuffer;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use http::uri::Authority;
use http::{HeaderMap, HeaderValue, Method, Request, header};

use crate::error::Error;
use crate::hmac::{
    self, HEADER_IRIS_MESSAGE_ID, IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE,
    IRIS_SIGNATURE_VERSION, IRIS_TIMESTAMP, MAX_MESSAGE_ID_BYTES, SIGNATURE_VERSION_V3, Signer,
    WebhookTranscript, header_text, hex_into, normalize_message_id, sha256_hex,
};
use crate::request_target::canonical_target;

#[derive(Debug)]
pub struct WebhookSigner(Signer);

impl WebhookSigner {
    pub fn new(secret: &str) -> Result<Self, Error> {
        Ok(Self(Signer::new(signing_secret(secret)?)))
    }

    pub fn sign_request<B: AsRef<[u8]>>(&self, request: &mut Request<B>) -> Result<(), Error> {
        with_fresh_stamp(|timestamp, nonce| {
            check_method(request.method())?;
            sign_post(request, timestamp, nonce, |message| message.sign(&self.0))
        })
    }
}

pub fn sign_request<B: AsRef<[u8]>>(request: &mut Request<B>, secret: &str) -> Result<(), Error> {
    with_fresh_stamp(|timestamp, nonce| sign_with(request, secret, timestamp, nonce))
}

fn with_fresh_stamp(sign: impl FnOnce(&str, &str) -> Result<(), Error>) -> Result<(), Error> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::message("webhooksign: system clock is before the Unix epoch"))?
        .as_millis();
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("webhooksign: secure random source failed"))?;
    sign(
        timestamp.format_into(&mut NumBuffer::new()),
        hex_into(&random, &mut [0; 32]),
    )
}

fn signing_message_id(headers: &HeaderMap) -> Result<(&str, bool), Error> {
    let mut values = headers.get_all(&IRIS_MESSAGE_ID).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return Err(Error::message(format!(
            "webhooksign: exactly one {HEADER_IRIS_MESSAGE_ID} header is required"
        )));
    };
    let message_id = header_text(value).and_then(normalize_message_id).ok_or_else(|| {
        Error::message(format!(
            "webhooksign: {HEADER_IRIS_MESSAGE_ID} header exceeds {MAX_MESSAGE_ID_BYTES} bytes or carries a non-canonical byte"
        ))
    })?;
    if message_id.is_empty() {
        return Err(Error::message(format!(
            "webhooksign: {HEADER_IRIS_MESSAGE_ID} header is blank"
        )));
    }
    Ok((message_id, message_id.len() != value.as_bytes().len()))
}

fn signing_authority<B>(request: &Request<B>) -> Result<hmac::ParsedAuthority<'_>, Error> {
    let raw = request.uri().authority().map_or("", Authority::as_str);
    let authority = hmac::validate_authority(raw)
        .map_err(|error| error.context("webhooksign: URL authority"))?;
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let (host, None) = (hosts.next(), hosts.next()) else {
        return Err(Error::message(
            "webhooksign: request carries more than one Host header",
        ));
    };
    let Some(value) = host else {
        return Ok(authority);
    };
    let host = header_text(value)
        .ok_or_else(|| Error::message("webhooksign: request Host is not valid text"))?;
    if host.is_empty() || host == raw {
        return Ok(authority);
    }
    let parsed_host = hmac::validate_authority(host)
        .map_err(|error| error.context("webhooksign: request Host authority"))?;
    if authority != parsed_host {
        return Err(Error::message(
            "webhooksign: request Host authority does not match URL authority",
        ));
    }
    Ok(authority)
}

fn header_value(
    value: impl TryInto<HeaderValue, Error = header::InvalidHeaderValue>,
) -> Result<HeaderValue, Error> {
    value
        .try_into()
        .map_err(|_| Error::message("webhooksign: signed header value is not a valid HTTP header"))
}

fn signing_target(uri: &http::Uri) -> Result<Cow<'_, str>, Error> {
    canonical_target(uri.path_and_query().map_or("/", |target| target.as_str()))
        .map_err(|error| Error::caused("webhooksign: canonicalize request target", error))
}

fn check_method(method: &Method) -> Result<(), Error> {
    if method != Method::POST {
        return Err(Error::message(format!(
            "webhooksign: request method must be POST, got {:?}",
            method.as_str()
        )));
    }
    Ok(())
}

fn signing_secret(secret: &str) -> Result<&str, Error> {
    let secret = secret.trim();
    if secret.is_empty() {
        return Err(Error::message("webhooksign: secret is required"));
    }
    Ok(secret)
}

pub(crate) fn sign_with<B: AsRef<[u8]>>(
    request: &mut Request<B>,
    secret: &str,
    timestamp: &str,
    nonce: &str,
) -> Result<(), Error> {
    check_method(request.method())?;
    let secret = signing_secret(secret)?;
    sign_post(request, timestamp, nonce, |message| {
        message.sign(&Signer::new(secret))
    })
}

fn sign_post<B: AsRef<[u8]>>(
    request: &mut Request<B>,
    timestamp: &str,
    nonce: &str,
    sign: impl FnOnce(WebhookTranscript<'_>) -> [u8; 64],
) -> Result<(), Error> {
    let (message_id, trimmed) = signing_message_id(request.headers())?;
    let (timestamp, nonce) = (timestamp.trim(), nonce.trim());
    if timestamp.is_empty() || nonce.is_empty() {
        return Err(Error::message(
            "webhooksign: timestamp and nonce are required",
        ));
    }
    let authority = signing_authority(request)?;
    let target = signing_target(request.uri())?;
    let body_sha256 = sha256_hex(request.body().as_ref());
    let signature = sign(WebhookTranscript {
        authority,
        method: request.method().as_str(),
        target: &target,
        timestamp,
        nonce,
        message_id,
        body_sha256: &body_sha256,
    });
    let values = [
        (
            IRIS_SIGNATURE_VERSION,
            HeaderValue::from_static(SIGNATURE_VERSION_V3),
        ),
        (IRIS_TIMESTAMP, header_value(timestamp)?),
        (IRIS_NONCE, header_value(nonce)?),
        (IRIS_BODY_SHA256, header_value(body_sha256)?),
        (IRIS_SIGNATURE, header_value(signature.as_slice())?),
    ];
    if trimmed {
        let normalized = header_value(message_id)?;
        request.headers_mut().insert(IRIS_MESSAGE_ID, normalized);
    }
    let headers = request.headers_mut();
    if headers.keys_len() < values.len() {
        headers.reserve(values.len());
    }
    for (name, value) in values {
        headers.insert(name, value);
    }
    Ok(())
}
