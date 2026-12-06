#[cfg(test)]
mod tests;

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use http::uri::Authority;
use http::{HeaderMap, HeaderValue, Method, Request, header};

use crate::error::Error;
use crate::hmac::{
    HEADER_IRIS_MESSAGE_ID, IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE,
    IRIS_SIGNATURE_VERSION, IRIS_TIMESTAMP, MAX_MESSAGE_ID_BYTES, SIGNATURE_VERSION_V3, Signer,
    WebhookTranscript, canonical_target, hex, normalize_message_id, sha256_hex,
};

struct Signing<'a> {
    method: &'a str,
    target: &'a str,
    timestamp: &'a str,
    nonce: &'a str,
    message_id: &'a str,
    body_sha256: &'a str,
}

impl Signing<'_> {
    fn canonical(&self, authority: &str) -> Result<String, crate::hmac::AuthorityError> {
        WebhookTranscript {
            authority,
            method: self.method,
            target: self.target,
            timestamp: self.timestamp,
            nonce: self.nonce,
            message_id: self.message_id,
            body_sha256: self.body_sha256,
        }
        .canonical()
    }
}

pub fn sign_request<B: AsRef<[u8]>>(request: &mut Request<B>, secret: &str) -> Result<(), Error> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::message("webhooksign: system clock is before the Unix epoch"))?
        .as_millis()
        .to_string();
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("webhooksign: secure random source failed"))?;
    sign_with(request, secret, &timestamp, &hex(&random))
}

fn header_text(value: &HeaderValue) -> Option<&str> {
    std::str::from_utf8(value.as_bytes()).ok()
}

fn signing_message_id(headers: &HeaderMap) -> Result<String, Error> {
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
    Ok(message_id.to_owned())
}

fn canonical_request<B>(request: &Request<B>, signing: &Signing<'_>) -> Result<String, Error> {
    let url_authority = request.uri().authority().map_or("", Authority::as_str);
    let url_canonical = signing.canonical(url_authority).map_err(|error| {
        Error::message(format!(
            "canonical request: webhooksign: canonicalize URL authority: {error}"
        ))
    })?;
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let (host, None) = (hosts.next(), hosts.next()) else {
        return Err(Error::message(
            "canonical request: webhooksign: request carries more than one Host header",
        ));
    };
    let host = match host {
        None => return Ok(url_canonical),
        Some(value) => header_text(value).ok_or_else(|| {
            Error::message("canonical request: webhooksign: request Host is not valid text")
        })?,
    };
    if host.is_empty() {
        return Ok(url_canonical);
    }
    let host_canonical = signing.canonical(host).map_err(|error| {
        Error::message(format!(
            "canonical request: webhooksign: canonicalize request Host authority: {error}"
        ))
    })?;
    if host_canonical != url_canonical {
        return Err(Error::message(
            "canonical request: webhooksign: request Host authority does not match URL authority",
        ));
    }
    Ok(host_canonical)
}

fn header_value(value: &str) -> Result<HeaderValue, Error> {
    HeaderValue::from_str(value)
        .map_err(|_| Error::message("webhooksign: signed header value is not a valid HTTP header"))
}

fn signing_target(uri: &http::Uri) -> Result<String, Error> {
    canonical_target(uri.path_and_query().map_or("/", |target| target.as_str()))
        .map_err(|error| Error::caused("webhooksign: canonicalize request target", error))
}

pub(crate) fn sign_with<B: AsRef<[u8]>>(
    request: &mut Request<B>,
    secret: &str,
    timestamp: &str,
    nonce: &str,
) -> Result<(), Error> {
    if request.method() != Method::POST {
        return Err(Error::message(format!(
            "webhooksign: request method must be POST, got {:?}",
            request.method().as_str()
        )));
    }
    let secret = secret.trim();
    if secret.is_empty() {
        return Err(Error::message("webhooksign: secret is required"));
    }
    let message_id = signing_message_id(request.headers())?;
    let (timestamp, nonce) = (timestamp.trim(), nonce.trim());
    if timestamp.is_empty() || nonce.is_empty() {
        return Err(Error::message(
            "webhooksign: timestamp and nonce are required",
        ));
    }
    let target = signing_target(request.uri())?;
    let body_sha256 = sha256_hex(request.body().as_ref());
    let signing = Signing {
        method: request.method().as_str(),
        target: &target,
        timestamp,
        nonce,
        message_id: &message_id,
        body_sha256: &body_sha256,
    };
    let signature = Signer::new(secret).sign(&canonical_request(request, &signing)?);
    let values = [
        (IRIS_SIGNATURE_VERSION, header_value(SIGNATURE_VERSION_V3)?),
        (IRIS_TIMESTAMP, header_value(timestamp)?),
        (IRIS_NONCE, header_value(nonce)?),
        (IRIS_BODY_SHA256, header_value(&body_sha256)?),
        (IRIS_SIGNATURE, header_value(&signature)?),
        (IRIS_MESSAGE_ID, header_value(&message_id)?),
    ];
    let headers = request.headers_mut();
    for (name, value) in values {
        headers.insert(name, value);
    }
    Ok(())
}
