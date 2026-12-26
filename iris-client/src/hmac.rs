#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU16;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest::{Digest, SHA256, digest};
use aws_lc_rs::hmac;
use http::{HeaderName, HeaderValue};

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

struct Canonical<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

impl Canonical<'_> {
    fn with_capacity<R>(capacity: usize, fill: impl FnOnce(&mut Canonical<'_>) -> R) -> R {
        let mut inline = [0; 512];
        let mut large;
        let bytes = if capacity <= inline.len() {
            &mut inline[..]
        } else {
            large = vec![0; capacity];
            &mut large[..]
        };
        fill(&mut Canonical { bytes, len: 0 })
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn push(&mut self, text: &str) -> &mut [u8] {
        let start = self.len;
        self.len += text.len();
        let field = &mut self.bytes[start..self.len];
        field.copy_from_slice(text.as_bytes());
        field
    }

    fn request(&mut self, method: &str, fields: &[&str]) {
        self.push(method).make_ascii_uppercase();
        for field in fields {
            self.push("\n");
            self.push(field);
        }
    }
}

impl fmt::Write for Canonical<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push(text);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Transcript<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub timestamp: &'a str,
    pub nonce: &'a str,
    pub body_sha256: &'a str,
}

impl Transcript<'_> {
    pub fn sign(&self, signer: &Signer) -> [u8; 64] {
        self.canonical(|message| signer.sign(message))
    }

    fn canonical<R>(&self, use_message: impl FnOnce(&[u8]) -> R) -> R {
        let fields = [self.target, self.timestamp, self.nonce, self.body_sha256];
        Canonical::with_capacity(self.method.len() + field_bytes(&fields), |message| {
            message.request(self.method, &fields);
            use_message(message.as_bytes())
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WebhookTranscript<'a> {
    pub authority: ParsedAuthority<'a>,
    pub method: &'a str,
    pub target: &'a str,
    pub timestamp: &'a str,
    pub nonce: &'a str,
    pub message_id: &'a str,
    pub body_sha256: &'a str,
}

impl WebhookTranscript<'_> {
    pub fn sign(&self, signer: &Signer) -> [u8; 64] {
        self.canonical(|message, _| signer.sign(message))
    }

    pub fn verified_nonce_key<'k>(
        &self,
        signer: &Signer,
        signature: &str,
        storage: &'k mut [u8],
    ) -> Option<Cow<'k, str>> {
        self.canonical(|message, nonce_key| {
            let expected = signer.sign(message);
            verify_slices_are_equal(signature.as_bytes(), &expected).ok()?;
            let key = if let Some(short) = storage.get_mut(..nonce_key.len()) {
                short.copy_from_slice(nonce_key);
                Cow::Borrowed(std::str::from_utf8(short).expect("nonce key is UTF-8"))
            } else {
                Cow::Owned(
                    std::str::from_utf8(nonce_key)
                        .expect("nonce key is UTF-8")
                        .to_owned(),
                )
            };
            Some(key)
        })
    }

    fn canonical<R>(&self, use_message: impl FnOnce(&[u8], &[u8]) -> R) -> R {
        let fields = [self.target, self.timestamp, self.nonce];
        let capacity = SIGNATURE_VERSION_V3.len()
            + self.authority.max_len()
            + self.method.len()
            + field_bytes(&fields)
            + self.message_id.len()
            + self.body_sha256.len()
            + 4;
        Canonical::with_capacity(capacity, |message| {
            message.push(SIGNATURE_VERSION_V3);
            message.push("\n");
            self.authority.append_to(message);
            message.push("\n");
            let start = message.len;
            message.request(self.method, &fields);
            let key = start..message.len;
            message.push("\n");
            message.push(self.message_id);
            message.push("\n");
            message.push(self.body_sha256).make_ascii_lowercase();
            use_message(message.as_bytes(), &message.bytes[key])
        })
    }
}

fn field_bytes(fields: &[&str]) -> usize {
    fields.iter().map(|field| field.len() + 1).sum()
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

    pub fn sign(&self, canonical: &[u8]) -> [u8; 64] {
        let tag = hmac::sign(&self.key, canonical);
        let mut signature = [0; 64];
        write_hex(tag.as_ref(), &mut signature);
        signature
    }
}

const fn hex_pair(byte: u8) -> [u8; 2] {
    const fn digit(nibble: u8) -> u8 {
        if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + (nibble - 10)
        }
    }
    [digit(byte >> 4), digit(byte & 15)]
}

pub fn digest_hex(hash: &Digest) -> [u8; 64] {
    let mut output = [0; 64];
    write_hex(hash.as_ref(), &mut output);
    output
}

pub fn sha256_hex_into<'a>(body: &[u8], output: &'a mut [u8; 64]) -> &'a str {
    if body.is_empty() {
        return EMPTY_BODY_SHA256_HEX;
    }
    hex_into(digest(&SHA256, body).as_ref(), output)
}

fn write_hex(bytes: &[u8], output: &mut [u8]) {
    assert_eq!(output.len(), 2 * bytes.len());
    let (pairs, _) = output.as_chunks_mut::<2>();
    for (pair, &byte) in pairs.iter_mut().zip(bytes) {
        *pair = hex_pair(byte);
    }
}

pub fn hex_into<'a>(bytes: &[u8], output: &'a mut [u8]) -> &'a str {
    write_hex(bytes, output);
    std::str::from_utf8(output).expect("hexadecimal digits are ASCII")
}

pub fn sha256_hex(body: &[u8]) -> String {
    sha256_hex_into(body, &mut [0; 64]).to_owned()
}

pub fn header_text(value: &HeaderValue) -> Option<&str> {
    std::str::from_utf8(value.as_bytes()).ok()
}

const HOST_BYTES: [bool; 256] = {
    let mut allowed = [false; 256];
    let mut byte = 0_u8;
    while byte.is_ascii() {
        allowed[byte as usize] = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_');
        byte += 1;
    }
    allowed
};

const MESSAGE_ID_BYTES: [bool; 256] = {
    let mut allowed = HOST_BYTES;
    allowed[b':' as usize] = true;
    allowed[b'/' as usize] = true;
    allowed
};

pub fn normalize_message_id(raw: &str) -> Option<&str> {
    let message_id = raw.trim();
    if message_id.len() > MAX_MESSAGE_ID_BYTES {
        return None;
    }
    message_id
        .bytes()
        .all(|byte| MESSAGE_ID_BYTES[usize::from(byte)])
        .then_some(message_id)
}

pub fn validate_authority(authority: &str) -> Result<ParsedAuthority<'_>, Error> {
    parse_authority(authority).map_err(|error| Error::invalid_input(error.to_string()))
}

#[derive(Clone, Copy, Debug)]
enum ParsedHost<'a> {
    Ipv6(Ipv6Addr),
    Ipv4(Ipv4Addr),
    Name(&'a str),
}

#[derive(Clone, Copy, Debug)]
pub struct ParsedAuthority<'a> {
    host: ParsedHost<'a>,
    port: Option<NonZeroU16>,
}

impl PartialEq for ParsedAuthority<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.port == other.port
            && match (&self.host, &other.host) {
                (ParsedHost::Ipv6(a), ParsedHost::Ipv6(b)) => a == b,
                (ParsedHost::Ipv4(a), ParsedHost::Ipv4(b)) => a == b,
                (ParsedHost::Name(a), ParsedHost::Name(b)) => a.eq_ignore_ascii_case(b),
                _ => false,
            }
    }
}

impl Eq for ParsedAuthority<'_> {}

impl ParsedAuthority<'_> {
    const fn max_len(&self) -> usize {
        let host_len = match self.host {
            ParsedHost::Name(host) => host.len(),
            ParsedHost::Ipv4(_) => 15,
            ParsedHost::Ipv6(_) => 41,
        };
        host_len + if self.port.is_some() { 6 } else { 0 }
    }

    fn append_to(&self, message: &mut Canonical<'_>) {
        match self.host {
            ParsedHost::Ipv6(address) => {
                let _ = write!(message, "[{address}]");
            }
            ParsedHost::Ipv4(address) => {
                let _ = write!(message, "{address}");
            }
            ParsedHost::Name(host) => message.push(host).make_ascii_lowercase(),
        }
        if let Some(port) = self.port {
            message.push(":");
            message.push(port.get().format_into(&mut fmt::NumBuffer::new()));
        }
    }
}

pub fn parse_authority(authority: &str) -> Result<ParsedAuthority<'_>, AuthorityError> {
    if authority.is_empty() || authority.trim() != authority {
        return Err(AuthorityError::SurroundingWhitespace);
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, suffix) = rest
            .split_once(']')
            .filter(|(host, _)| !host.is_empty())
            .ok_or(AuthorityError::InvalidBracketedHost)?;
        let port = match suffix.strip_prefix(':') {
            _ if suffix.is_empty() => None,
            Some(port) if !port.is_empty() => Some(port),
            _ => return Err(AuthorityError::InvalidBracketedSuffix),
        };
        let address: Ipv6Addr = host.parse().map_err(|_| AuthorityError::InvalidIpv6Host)?;
        (ParsedHost::Ipv6(address), port)
    } else {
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
        (parse_host(host)?, port)
    };
    let port = match port {
        None => None,
        Some(port) if port.bytes().all(|byte| byte.is_ascii_digit()) => Some(
            port.parse::<NonZeroU16>()
                .map_err(|_| AuthorityError::InvalidPort)?,
        ),
        Some(_) => return Err(AuthorityError::InvalidPort),
    };
    Ok(ParsedAuthority { host, port })
}

fn parse_host(host: &str) -> Result<ParsedHost<'_>, AuthorityError> {
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        return Ok(ParsedHost::Ipv4(address));
    }
    if host.bytes().all(|byte| HOST_BYTES[usize::from(byte)]) {
        return Ok(ParsedHost::Name(host));
    }
    Err(AuthorityError::InvalidHost)
}
