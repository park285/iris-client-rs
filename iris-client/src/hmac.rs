#[cfg(test)]
mod tests;

use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::hmac;
use http::HeaderName;

use crate::error::Error;

pub const EMPTY_BODY_SHA256_HEX: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

pub const HEADER_IRIS_TIMESTAMP: &str = "X-Iris-Timestamp";
pub const HEADER_IRIS_NONCE: &str = "X-Iris-Nonce";
pub const HEADER_IRIS_SIGNATURE: &str = "X-Iris-Signature";
pub const HEADER_IRIS_BODY_SHA256: &str = "X-Iris-Body-Sha256";
pub const HEADER_IRIS_MESSAGE_ID: &str = "X-Iris-Message-Id";
pub const HEADER_IRIS_SIGNATURE_VERSION: &str = "X-Iris-Signature-Version";
pub const SIGNATURE_VERSION_V3: &str = "v3";

pub const IRIS_TIMESTAMP: HeaderName = HeaderName::from_static("x-iris-timestamp");
pub const IRIS_NONCE: HeaderName = HeaderName::from_static("x-iris-nonce");
pub const IRIS_SIGNATURE: HeaderName = HeaderName::from_static("x-iris-signature");
pub const IRIS_BODY_SHA256: HeaderName = HeaderName::from_static("x-iris-body-sha256");
pub const IRIS_MESSAGE_ID: HeaderName = HeaderName::from_static("x-iris-message-id");
pub const IRIS_SIGNATURE_VERSION: HeaderName = HeaderName::from_static("x-iris-signature-version");

pub const MAX_MESSAGE_ID_BYTES: usize = 256;

#[derive(Clone, Copy, Debug)]
pub struct Transcript<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub timestamp: &'a str,
    pub nonce: &'a str,
    pub body_sha256: &'a str,
}

impl Transcript<'_> {
    pub fn sign(&self, signer: &Signer) -> String {
        signer.sign(&self.canonical())
    }

    fn canonical(&self) -> String {
        let fields = [self.target, self.timestamp, self.nonce, self.body_sha256];
        let mut message = String::with_capacity(self.method.len() + field_bytes(&fields));
        push_request(&mut message, self.method, &fields);
        message
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WebhookTranscript<'a> {
    pub authority: &'a str,
    pub method: &'a str,
    pub target: &'a str,
    pub timestamp: &'a str,
    pub nonce: &'a str,
    pub message_id: &'a str,
    pub body_sha256: &'a str,
}

impl WebhookTranscript<'_> {
    pub fn sign(&self, signer: &Signer) -> Result<String, AuthorityError> {
        Ok(signer.sign(&self.canonical()?))
    }

    fn canonical(&self) -> Result<String, AuthorityError> {
        let authority = parse_authority(self.authority)?;
        let fields = [self.target, self.timestamp, self.nonce, self.message_id];
        let mut message = String::with_capacity(
            SIGNATURE_VERSION_V3.len()
                + self.authority.len()
                + self.method.len()
                + field_bytes(&fields)
                + self.body_sha256.len()
                + 3,
        );
        message.push_str(SIGNATURE_VERSION_V3);
        message.push('\n');
        authority.append_to(&mut message);
        message.push('\n');
        push_request(&mut message, self.method, &fields);
        message.push('\n');
        push_lowercase(&mut message, self.body_sha256);
        Ok(message)
    }
}

fn field_bytes(fields: &[&str]) -> usize {
    fields.iter().map(|field| field.len() + 1).sum()
}

fn push_request(message: &mut String, method: &str, fields: &[&str]) {
    let start = message.len();
    message.push_str(method);
    message[start..].make_ascii_uppercase();
    for field in fields {
        message.push('\n');
        message.push_str(field);
    }
}

fn push_lowercase(message: &mut String, text: &str) {
    let start = message.len();
    message.push_str(text);
    message[start..].make_ascii_lowercase();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthorityError {
    SurroundingWhitespace,
    InvalidBracketedHost,
    InvalidBracketedSuffix,
    UnmatchedBrackets,
    UnbracketedIpv6,
    EmptyHostOrPort,
    InvalidIpv6Host,
    InvalidHost,
    InvalidPort,
}

impl fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::SurroundingWhitespace => "is empty or carries surrounding whitespace",
            Self::InvalidBracketedHost => "has an invalid bracketed host",
            Self::InvalidBracketedSuffix => "has an invalid bracketed host suffix",
            Self::UnmatchedBrackets => "has unmatched brackets",
            Self::UnbracketedIpv6 => "IPv6 host must be bracketed",
            Self::EmptyHostOrPort => "has an empty host or port",
            Self::InvalidIpv6Host => "has an invalid IPv6 host",
            Self::InvalidHost => "host must be an ASCII hostname or IP literal",
            Self::InvalidPort => "has an invalid port",
        };
        write!(f, "iris: webhook authority {message}")
    }
}

impl std::error::Error for AuthorityError {}

pub struct Signer {
    key: hmac::Key,
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer").finish_non_exhaustive()
    }
}

impl Signer {
    pub fn new(secret: &str) -> Self {
        Self {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
        }
    }

    pub fn sign(&self, canonical: &str) -> String {
        hex(hmac::sign(&self.key, canonical.as_bytes()).as_ref())
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    push_hex(&mut text, bytes);
    text
}

pub fn push_hex(text: &mut String, bytes: &[u8]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
}

pub fn sha256_hex(body: &[u8]) -> String {
    if body.is_empty() {
        return EMPTY_BODY_SHA256_HEX.to_owned();
    }
    hex(digest(&SHA256, body).as_ref())
}

pub fn normalize_message_id(raw: &str) -> Option<&str> {
    let message_id = raw.trim();
    if message_id.len() > MAX_MESSAGE_ID_BYTES {
        return None;
    }
    message_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:/".contains(&byte))
        .then_some(message_id)
}

pub fn same_authority(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (parse_authority(left), parse_authority(right)) else {
        return false;
    };
    left.port == right.port && hosts_equal(&left.host, &right.host)
}

pub fn validate_authority(authority: &str) -> Result<(), Error> {
    parse_authority(authority)
        .map(|_| ())
        .map_err(|error| Error::invalid_input(error.to_string()))
}

enum ParsedHost<'a> {
    Ipv6(Ipv6Addr),
    Ipv4(Ipv4Addr),
    Name(&'a str),
}

struct ParsedAuthority<'a> {
    host: ParsedHost<'a>,
    port: Option<NonZeroU16>,
}

impl ParsedAuthority<'_> {
    fn append_to(&self, message: &mut String) {
        match self.host {
            ParsedHost::Ipv6(address) => {
                let _ = write!(message, "[{address}]");
            }
            ParsedHost::Ipv4(address) => {
                let _ = write!(message, "{address}");
            }
            ParsedHost::Name(host) => push_lowercase(message, host),
        }
        if let Some(port) = self.port {
            let _ = write!(message, ":{port}");
        }
    }
}

fn hosts_equal(left: &ParsedHost<'_>, right: &ParsedHost<'_>) -> bool {
    match (left, right) {
        (ParsedHost::Ipv6(a), ParsedHost::Ipv6(b)) => a == b,
        (ParsedHost::Ipv4(a), ParsedHost::Ipv4(b)) => a == b,
        (ParsedHost::Name(a), ParsedHost::Name(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

fn parse_authority(authority: &str) -> Result<ParsedAuthority<'_>, AuthorityError> {
    if authority.is_empty() || authority.trim() != authority {
        return Err(AuthorityError::SurroundingWhitespace);
    }
    let parts = split_authority(authority)?;
    let host = parse_host(parts.host, parts.bracketed)?;
    let Some(port) = parts.port else {
        return Ok(ParsedAuthority { host, port: None });
    };
    if !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(AuthorityError::InvalidPort);
    }
    let number: NonZeroU16 = port.parse().map_err(|_| AuthorityError::InvalidPort)?;
    Ok(ParsedAuthority {
        host,
        port: Some(number),
    })
}

struct AuthorityParts<'a> {
    host: &'a str,
    port: Option<&'a str>,
    bracketed: bool,
}

fn split_authority(authority: &str) -> Result<AuthorityParts<'_>, AuthorityError> {
    if let Some(rest) = authority.strip_prefix('[') {
        let closing = rest
            .find(']')
            .filter(|index| *index > 0)
            .ok_or(AuthorityError::InvalidBracketedHost)?;
        let host = &rest[..closing];
        let suffix = &rest[closing + 1..];
        let port = match suffix.strip_prefix(':') {
            _ if suffix.is_empty() => None,
            Some(port) if !port.is_empty() => Some(port),
            _ => return Err(AuthorityError::InvalidBracketedSuffix),
        };
        return Ok(AuthorityParts {
            host,
            port,
            bracketed: true,
        });
    }
    if authority.contains(['[', ']']) {
        return Err(AuthorityError::UnmatchedBrackets);
    }
    let (host, port) = match authority.split_once(':') {
        None => (authority, None),
        Some((_, rest)) if rest.contains(':') => return Err(AuthorityError::UnbracketedIpv6),
        Some((host, port)) => (host, Some(port)),
    };
    if host.is_empty() || port.is_some_and(str::is_empty) {
        return Err(AuthorityError::EmptyHostOrPort);
    }
    Ok(AuthorityParts {
        host,
        port,
        bracketed: false,
    })
}

fn parse_host(host: &str, bracketed: bool) -> Result<ParsedHost<'_>, AuthorityError> {
    if bracketed {
        let address: Ipv6Addr = host.parse().map_err(|_| AuthorityError::InvalidIpv6Host)?;
        return Ok(ParsedHost::Ipv6(address));
    }
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return Ok(ParsedHost::Ipv4(address));
    }
    if host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    {
        return Ok(ParsedHost::Name(host));
    }
    Err(AuthorityError::InvalidHost)
}
