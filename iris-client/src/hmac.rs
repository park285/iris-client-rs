#[cfg(test)]
mod tests;

use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::hmac;
use http::HeaderName;

use crate::error::{Error, ErrorKind};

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

const WEBHOOK_TRANSCRIPT_FRAMING_BYTES: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TargetError {
    MalformedQuery,
    DuplicateQueryKey,
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedQuery => {
                f.write_str("iris: request target has malformed percent-encoding in query")
            }
            Self::DuplicateQueryKey => fmt::Display::fmt(&ErrorKind::DuplicateQueryKey, f),
        }
    }
}

impl std::error::Error for TargetError {}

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
        let fields = [self.target, self.timestamp, self.nonce, self.body_sha256];
        let mut message = Vec::with_capacity(
            self.method.len() + fields.iter().map(|field| field.len() + 1).sum::<usize>(),
        );
        write_ascii_upper(&mut message, self.method);
        for field in fields {
            message.push(b'\n');
            message.extend_from_slice(field.as_bytes());
        }
        hex(hmac::sign(&signer.key, &message).as_ref())
    }

    #[cfg(test)]
    pub fn canonical(&self) -> String {
        [
            self.method.to_ascii_uppercase().as_str(),
            self.target,
            self.timestamp,
            self.nonce,
            self.body_sha256,
        ]
        .join("\n")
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
        let parsed = parse_authority(self.authority)?;
        let fields = [self.target, self.timestamp, self.nonce, self.message_id];
        let mut message = Vec::with_capacity(
            WEBHOOK_TRANSCRIPT_FRAMING_BYTES
                + self.authority.len()
                + self.method.len()
                + fields.iter().map(|field| field.len() + 1).sum::<usize>()
                + self.body_sha256.len(),
        );
        message.extend_from_slice(SIGNATURE_VERSION_V3.as_bytes());
        message.push(b'\n');
        write_parsed_authority(&mut message, &parsed);
        message.push(b'\n');
        write_ascii_upper(&mut message, self.method);
        for field in fields {
            message.push(b'\n');
            message.extend_from_slice(field.as_bytes());
        }
        message.push(b'\n');
        write_ascii_lower(&mut message, self.body_sha256);
        Ok(hex(hmac::sign(&signer.key, &message).as_ref()))
    }

    #[cfg(test)]
    pub fn canonical(&self) -> Result<String, AuthorityError> {
        let parsed = parse_authority(self.authority)?;
        let mut authority = String::new();
        write_parsed_authority(&mut authority, &parsed);
        Ok([
            SIGNATURE_VERSION_V3,
            authority.as_str(),
            self.method.to_ascii_uppercase().as_str(),
            self.target,
            self.timestamp,
            self.nonce,
            self.message_id,
            self.body_sha256.to_ascii_lowercase().as_str(),
        ]
        .join("\n"))
    }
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
        let (split, message) = match self {
            Self::SurroundingWhitespace => (false, "is empty or carries surrounding whitespace"),
            Self::InvalidBracketedHost => (true, "has an invalid bracketed host"),
            Self::InvalidBracketedSuffix => (true, "has an invalid bracketed host suffix"),
            Self::UnmatchedBrackets => (true, "has unmatched brackets"),
            Self::UnbracketedIpv6 => (true, "IPv6 host must be bracketed"),
            Self::EmptyHostOrPort => (true, "has an empty host or port"),
            Self::InvalidIpv6Host => (false, "has an invalid IPv6 host"),
            Self::InvalidHost => (false, "host must be an ASCII hostname or IP literal"),
            Self::InvalidPort => (false, "has an invalid port"),
        };
        let split = if split { "split authority: " } else { "" };
        write!(
            f,
            "canonical authority: {split}iris: webhook authority {message}"
        )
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

    #[cfg(test)]
    pub fn sign(&self, canonical: &str) -> String {
        hex(hmac::sign(&self.key, canonical.as_bytes()).as_ref())
    }
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

pub fn sha256_hex(body: &[u8]) -> String {
    if body.is_empty() {
        return EMPTY_BODY_SHA256_HEX.to_owned();
    }
    hex(digest(&SHA256, body).as_ref())
}

pub fn canonical_target(target: &str) -> Result<String, TargetError> {
    canonicalize(target, false)
}

pub fn canonical_request_target(target: &str) -> Result<String, TargetError> {
    canonicalize(target, true)
}

struct Pair {
    key: String,
    value: Option<String>,
}

fn canonicalize(target: &str, reject_duplicates: bool) -> Result<String, TargetError> {
    let Some((path, raw_query)) = target.split_once('?') else {
        return Ok(target.to_owned());
    };
    if raw_query.is_empty() {
        return Ok(path.to_owned());
    }
    let mut pairs = parse_query(raw_query).ok_or(TargetError::MalformedQuery)?;
    if pairs.is_empty() {
        return Ok(path.to_owned());
    }
    pairs.sort_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then_with(|| left.value.cmp(&right.value))
    });
    if reject_duplicates
        && pairs
            .array_windows()
            .any(|[left, right]| left.key == right.key)
    {
        return Err(TargetError::DuplicateQueryKey);
    }
    let mut output = String::with_capacity(path.len() + raw_query.len() + 1);
    output.push_str(path);
    output.push('?');
    for (index, pair) in pairs.iter().enumerate() {
        if index > 0 {
            output.push('&');
        }
        output.push_str(&pair.key);
        if let Some(value) = &pair.value {
            output.push('=');
            output.push_str(value);
        }
    }
    Ok(output)
}

fn parse_query(raw_query: &str) -> Option<Vec<Pair>> {
    raw_query
        .split('&')
        .filter(|raw_pair| !raw_pair.is_empty())
        .map(|raw_pair| {
            let (raw_key, raw_value) = match raw_pair.split_once('=') {
                Some((key, value)) => (key, Some(value)),
                None => (raw_pair, None),
            };
            let key = encode_query_component(&decode_strict(raw_key)?);
            let value = match raw_value {
                Some(raw) => Some(encode_query_component(&decode_strict(raw)?)),
                None => None,
            };
            Some(Pair { key, value })
        })
        .collect()
}

fn decode_strict(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            output.push(bytes[index]);
            index += 1;
            continue;
        }
        let high = bytes.get(index + 1).copied().and_then(hex_value)?;
        let low = bytes.get(index + 2).copied().and_then(hex_value)?;
        output.push((high << 4) | low);
        index += 3;
    }
    String::from_utf8(output).ok()
}

const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub fn encode_query_component(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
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

trait ByteSink {
    fn write_bytes(&mut self, bytes: &[u8]);
}

impl ByteSink for Vec<u8> {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

#[cfg(test)]
impl ByteSink for String {
    fn write_bytes(&mut self, bytes: &[u8]) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            self.push_str(text);
        }
    }
}

struct StackWriter<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackWriter<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl<const N: usize> fmt::Write for StackWriter<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let bytes = text.as_bytes();
        let end = self.len + bytes.len();
        if end > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

fn write_parsed_authority(sink: &mut impl ByteSink, parsed: &ParsedAuthority<'_>) {
    match parsed.host {
        ParsedHost::Ipv6(address) => {
            let mut writer = StackWriter::<64>::new();
            let _ = write!(writer, "[{address}]");
            sink.write_bytes(writer.as_bytes());
        }
        ParsedHost::Ipv4(address) => {
            let mut writer = StackWriter::<32>::new();
            let _ = write!(writer, "{address}");
            sink.write_bytes(writer.as_bytes());
        }
        ParsedHost::Name(host) => write_ascii_lower(sink, host),
    }
    if let Some(port) = parsed.port {
        let mut writer = StackWriter::<8>::new();
        let _ = write!(writer, ":{port}");
        sink.write_bytes(writer.as_bytes());
    }
}

fn write_ascii_upper(sink: &mut impl ByteSink, text: &str) {
    let mut buf = [0_u8; 64];
    for chunk in text.as_bytes().chunks(64) {
        for (dst, src) in buf.iter_mut().zip(chunk) {
            *dst = src.to_ascii_uppercase();
        }
        sink.write_bytes(&buf[..chunk.len()]);
    }
}

fn write_ascii_lower(sink: &mut impl ByteSink, text: &str) {
    let mut buf = [0_u8; 64];
    for chunk in text.as_bytes().chunks(64) {
        for (dst, src) in buf.iter_mut().zip(chunk) {
            *dst = src.to_ascii_lowercase();
        }
        sink.write_bytes(&buf[..chunk.len()]);
    }
}
