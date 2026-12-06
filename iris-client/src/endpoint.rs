#[cfg(test)]
mod tests;

use std::fmt::Write;
use std::net::IpAddr;
use std::num::NonZeroU16;

use crate::error::Error;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Path,
    Host,
    Zone,
    UserPassword,
}

const fn should_escape(byte: u8, mode: Mode) -> bool {
    if byte.is_ascii_alphanumeric() {
        return false;
    }
    if matches!(mode, Mode::Host | Mode::Zone)
        && matches!(
            byte,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
    {
        return false;
    }
    match byte {
        b'-' | b'_' | b'.' | b'~' => false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => match mode {
            Mode::Path => byte == b'?',
            Mode::UserPassword => matches!(byte, b'@' | b'/' | b'?' | b':'),
            Mode::Host | Mode::Zone => true,
        },
        _ => true,
    }
}

const fn unhex(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => byte - b'A' + 10,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum UrlError {
    InvalidPort,
    Malformed,
}

fn check_escape(bytes: &[u8], index: usize, mode: Mode) -> Result<(), UrlError> {
    let valid = bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
        && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit);
    if !valid {
        return Err(UrlError::Malformed);
    }
    let escaped = &bytes[index..index + 3];
    if mode == Mode::Host && unhex(bytes[index + 1]) < 8 && escaped != b"%25" {
        return Err(UrlError::Malformed);
    }
    let value = (unhex(bytes[index + 1]) << 4) | unhex(bytes[index + 2]);
    if mode == Mode::Zone && escaped != b"%25" && value != b' ' && should_escape(value, Mode::Host)
    {
        return Err(UrlError::Malformed);
    }
    Ok(())
}

fn unescape(text: &str, mode: Mode) -> Result<Vec<u8>, UrlError> {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            check_escape(bytes, index, mode)?;
            output.push((unhex(bytes[index + 1]) << 4) | unhex(bytes[index + 2]));
            index += 3;
            continue;
        }
        if matches!(mode, Mode::Host | Mode::Zone) && byte < 0x80 && should_escape(byte, mode) {
            return Err(UrlError::Malformed);
        }
        output.push(byte);
        index += 1;
    }
    Ok(output)
}

fn unescape_text(text: &str, mode: Mode) -> Result<String, UrlError> {
    String::from_utf8(unescape(text, mode)?).map_err(|_| UrlError::Malformed)
}

fn escape(text: &[u8], mode: Mode) -> String {
    let mut output = String::with_capacity(text.len());
    for &byte in text {
        if should_escape(byte, mode) {
            let _ = write!(output, "%{byte:02X}");
        } else {
            output.push(char::from(byte));
        }
    }
    output
}

fn valid_encoded(text: &str) -> bool {
    text.bytes().all(|byte| {
        matches!(
            byte,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !should_escape(byte, Mode::Path)
    })
}

fn valid_optional_port(port: &str) -> bool {
    port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

#[derive(Default)]
struct GoUrl {
    scheme: String,
    opaque: String,
    user: bool,
    host: String,
    path: Vec<u8>,
    raw_path: String,
    raw_query: String,
    force_query: bool,
}

impl GoUrl {
    fn escaped_path(&self) -> String {
        if !self.raw_path.is_empty()
            && valid_encoded(&self.raw_path)
            && unescape(&self.raw_path, Mode::Path).is_ok_and(|path| path == self.path)
        {
            return self.raw_path.clone();
        }
        if self.path == b"*" {
            return "*".to_owned();
        }
        escape(&self.path, Mode::Path)
    }

    fn hostname(&self) -> &str {
        let host = split_host_port(&self.host).0;
        host.strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(host)
    }
}

fn split_host_port(host_port: &str) -> (&str, Option<&str>) {
    match host_port.rfind(':') {
        Some(colon) if valid_optional_port(&host_port[colon..]) => {
            (&host_port[..colon], Some(&host_port[colon + 1..]))
        }
        _ => (host_port, None),
    }
}

fn scheme_of(raw: &str) -> Result<(&str, &str), UrlError> {
    for (index, byte) in raw.bytes().enumerate() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' if index > 0 => {}
            b':' if index == 0 => return Err(UrlError::Malformed),
            b':' => return Ok((&raw[..index], &raw[index + 1..])),
            _ => return Ok(("", raw)),
        }
    }
    Ok(("", raw))
}

fn parse_request_uri(raw: &str) -> Result<GoUrl, UrlError> {
    if raw.is_empty() || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err(UrlError::Malformed);
    }
    let mut url = GoUrl::default();
    if raw == "*" {
        url.path = b"*".to_vec();
        return Ok(url);
    }
    let (scheme, mut rest) = scheme_of(raw)?;
    url.scheme = scheme.to_ascii_lowercase();
    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        url.force_query = true;
        rest = &rest[..rest.len() - 1];
    } else if let Some((head, query)) = rest.split_once('?') {
        query.clone_into(&mut url.raw_query);
        rest = head;
    }
    if !rest.starts_with('/') {
        if url.scheme.is_empty() {
            return Err(UrlError::Malformed);
        }
        rest.clone_into(&mut url.opaque);
        return Ok(url);
    }
    if !url.scheme.is_empty() && rest.starts_with("//") {
        let authority = &rest[2..];
        let split = authority.find('/').unwrap_or(authority.len());
        rest = &authority[split..];
        parse_authority(&mut url, &authority[..split])?;
    }
    set_path(&mut url, rest)?;
    Ok(url)
}

fn set_path(url: &mut GoUrl, raw: &str) -> Result<(), UrlError> {
    url.path = unescape(raw, Mode::Path)?;
    url.raw_path = if escape(&url.path, Mode::Path) == raw {
        String::new()
    } else {
        raw.to_owned()
    };
    Ok(())
}

fn parse_authority(url: &mut GoUrl, authority: &str) -> Result<(), UrlError> {
    let at = authority.rfind('@');
    let host_part = at.map_or(authority, |index| &authority[index + 1..]);
    url.host = parse_host(&url.scheme, host_part)?;
    let Some(index) = at else {
        return Ok(());
    };
    let userinfo = &authority[..index];
    let valid = userinfo.chars().all(|character| {
        character.is_ascii_alphanumeric() || "-._:~!$&'()*+,;=%@".contains(character)
    });
    if !valid {
        return Err(UrlError::Malformed);
    }
    let (username, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    unescape(username, Mode::UserPassword)?;
    unescape(password, Mode::UserPassword)?;
    url.user = true;
    Ok(())
}

fn parse_host(scheme: &str, host: &str) -> Result<String, UrlError> {
    match host.rfind('[') {
        Some(0) => parse_bracketed(host),
        Some(_) => Err(UrlError::Malformed),
        None => {
            if let Some(first) = host.find(':') {
                let strict = scheme == "http" || scheme == "https";
                let colon = if strict {
                    first
                } else {
                    host.rfind(':').unwrap_or(first)
                };
                if !valid_optional_port(&host[colon..]) {
                    return Err(UrlError::InvalidPort);
                }
            }
            unescape_text(host, Mode::Host)
        }
    }
}

fn parse_bracketed(host: &str) -> Result<String, UrlError> {
    let close = host.rfind(']').ok_or(UrlError::Malformed)?;
    let colon_port = &host[close + 1..];
    if !valid_optional_port(colon_port) {
        return Err(UrlError::InvalidPort);
    }
    let port = unescape_text(colon_port, Mode::Host)?;
    let hostname = &host[1..close];
    let unescaped = match hostname.find("%25") {
        Some(zone) => {
            unescape_text(&hostname[..zone], Mode::Host)?
                + &unescape_text(&hostname[zone..], Mode::Zone)?
        }
        None => unescape_text(hostname, Mode::Host)?,
    };
    let address = unescaped
        .split_once('%')
        .map_or(unescaped.as_str(), |(address, _)| address);
    match address.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) if valid_zone(&unescaped) => Ok(format!("[{unescaped}]{port}")),
        _ => Err(UrlError::Malformed),
    }
}

fn valid_zone(address: &str) -> bool {
    address
        .split_once('%')
        .is_none_or(|(_, zone)| !zone.is_empty())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseEndpoint {
    url: String,
    scheme: String,
    host: String,
    hostname: String,
    path: String,
}

impl BaseEndpoint {
    pub fn as_str(&self) -> &str {
        &self.url
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    pub fn port(&self) -> Option<&str> {
        split_host_port(&self.host)
            .1
            .filter(|port| !port.is_empty())
    }

    fn from_url(url: &GoUrl) -> Self {
        let path = url.escaped_path();
        let text = format!(
            "{}://{}{path}",
            url.scheme,
            escape(url.host.as_bytes(), Mode::Host)
        );
        Self {
            url: text,
            scheme: url.scheme.clone(),
            host: url.host.clone(),
            hostname: url.hostname().to_owned(),
            path,
        }
    }
}

impl std::fmt::Display for BaseEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.url)
    }
}

pub fn parse(raw: &str) -> Result<BaseEndpoint, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("base endpoint is empty".to_owned());
    }
    let url = parse_request_uri(trimmed).map_err(|error| match error {
        UrlError::InvalidPort => "base endpoint port must be numeric".to_owned(),
        UrlError::Malformed => "base endpoint is malformed".to_owned(),
    })?;
    validate(&url)?;
    if trimmed.contains('#') {
        return Err("base endpoint must not include a fragment".to_owned());
    }
    let normalized = trimmed.trim_end_matches('/');
    let url = parse_request_uri(normalized)
        .map_err(|_| "normalized base endpoint is malformed".to_owned())?;
    let base = BaseEndpoint::from_url(&url);
    base.url
        .parse::<http::Uri>()
        .map_err(|error| format!("base endpoint is not a request URI: {error}"))?;
    Ok(base)
}

fn validate(url: &GoUrl) -> Result<(), String> {
    if url.scheme.is_empty() || !url.opaque.is_empty() {
        return Err("base endpoint must be an absolute hierarchical URL".to_owned());
    }
    if url.scheme != "http" && url.scheme != "https" {
        return Err(format!(
            "base endpoint scheme must be http or https; got {:?}",
            url.scheme
        ));
    }
    if url.host.is_empty() || url.hostname().is_empty() {
        return Err("base endpoint must include a host".to_owned());
    }
    if split_host_port(&url.host)
        .1
        .is_some_and(|port| port.parse::<NonZeroU16>().is_err())
    {
        return Err("base endpoint port must be between 1 and 65535".to_owned());
    }
    if url.host.starts_with('[') && url.hostname().contains('%') {
        return Err("base endpoint must not include an IPv6 zone".to_owned());
    }
    if url.user {
        return Err("base endpoint must not include userinfo".to_owned());
    }
    if !url.raw_query.is_empty() || url.force_query {
        return Err("base endpoint must not include a query".to_owned());
    }
    Ok(())
}

pub fn parse_base_endpoint(raw: &str) -> Result<BaseEndpoint, Error> {
    parse(raw).map_err(|message| Error::message(format!("parse Iris base endpoint: {message}")))
}
