#[cfg(test)]
mod tests;

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::num::NonZeroU16;
use std::str::FromStr;

use http::Uri;

use crate::error::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BaseEndpoint {
    url: String,
    scheme: String,
    host: String,
    hostname: String,
    port: Option<NonZeroU16>,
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

    pub const fn port(&self) -> Option<NonZeroU16> {
        self.port
    }
}

impl fmt::Display for BaseEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}

impl FromStr for BaseEndpoint {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        parse_base_endpoint(raw)
    }
}

pub fn parse_base_endpoint(raw: &str) -> Result<BaseEndpoint, Error> {
    parse(raw)
        .map_err(|message| Error::invalid_input(format!("parse Iris base endpoint: {message}")))
}

pub fn parse(raw: &str) -> Result<BaseEndpoint, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("base endpoint is empty".to_owned());
    }
    check_raw_characters(trimmed)?;
    let normalized = trimmed.trim_end_matches('/');
    let uri: Uri = normalized
        .parse()
        .map_err(|_| "base endpoint is malformed".to_owned())?;
    let scheme = validate_scheme(&uri, normalized)?;
    if uri.query().is_some() {
        return Err("base endpoint must not include a query".to_owned());
    }
    let authority = uri
        .authority()
        .ok_or_else(|| "base endpoint must include a host".to_owned())?;
    let (host, hostname, port) = parse_authority(authority.as_str())?;
    let path_offset = scheme.len() + 3 + authority.as_str().len();
    let path = normalized
        .get(path_offset..)
        .ok_or_else(|| "base endpoint is malformed".to_owned())?;
    let url = format!("{scheme}://{host}{path}");
    Ok(BaseEndpoint {
        url,
        scheme: scheme.to_owned(),
        host,
        hostname,
        port,
        path: path.to_owned(),
    })
}

fn check_raw_characters(trimmed: &str) -> Result<(), String> {
    if trimmed
        .bytes()
        .any(|byte| byte < 0x20 || byte == 0x7f || byte.is_ascii_whitespace())
    {
        return Err("base endpoint is malformed".to_owned());
    }
    if trimmed.contains('#') {
        return Err("base endpoint must not include a fragment".to_owned());
    }
    if trimmed.contains('?') {
        return Err("base endpoint must not include a query".to_owned());
    }
    Ok(())
}

fn validate_scheme(uri: &Uri, normalized: &str) -> Result<&'static str, String> {
    let Some(raw_scheme) = uri.scheme_str() else {
        return Err("base endpoint must be an absolute hierarchical URL".to_owned());
    };
    let rest = normalized.get(raw_scheme.len()..).unwrap_or_default();
    if !rest.starts_with("://") {
        return Err("base endpoint must be an absolute hierarchical URL".to_owned());
    }
    if raw_scheme.eq_ignore_ascii_case("http") {
        return Ok("http");
    }
    if raw_scheme.eq_ignore_ascii_case("https") {
        return Ok("https");
    }
    Err("base endpoint scheme must be http or https".to_owned())
}

type AuthorityTuple = (String, String, Option<NonZeroU16>);

fn parse_authority(authority: &str) -> Result<AuthorityTuple, String> {
    if authority.contains('@') {
        return Err("base endpoint must not include userinfo".to_owned());
    }
    if authority.contains('%') {
        return Err("base endpoint host must not include percent-encoding or zones".to_owned());
    }
    if authority.starts_with('[') {
        return parse_bracketed_authority(authority);
    }
    if authority.contains(['[', ']']) {
        return Err("base endpoint is malformed".to_owned());
    }
    let (hostname, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(parse_port(port)?)),
        None => (authority, None),
    };
    if !valid_hostname(hostname) {
        return Err("base endpoint must include a valid ASCII host".to_owned());
    }
    let normalized_host = hostname.to_ascii_lowercase();
    let host = match port {
        Some(port) => format!("{normalized_host}:{port}"),
        None => normalized_host.clone(),
    };
    Ok((host, normalized_host, port))
}

fn parse_bracketed_authority(authority: &str) -> Result<AuthorityTuple, String> {
    let close = authority
        .find(']')
        .filter(|&index| index > 1)
        .ok_or_else(|| "base endpoint is malformed".to_owned())?;
    let raw_ip = &authority[1..close];
    let address: Ipv6Addr = raw_ip
        .parse()
        .map_err(|_| "base endpoint has an invalid IPv6 host".to_owned())?;
    let suffix = &authority[close + 1..];
    let port = if suffix.is_empty() {
        None
    } else if let Some(port_text) = suffix.strip_prefix(':') {
        Some(parse_port(port_text)?)
    } else {
        return Err("base endpoint is malformed".to_owned());
    };
    let hostname = address.to_string();
    let host = match port {
        Some(port) => format!("[{hostname}]:{port}"),
        None => format!("[{hostname}]"),
    };
    Ok((host, hostname, port))
}

fn parse_port(port: &str) -> Result<NonZeroU16, String> {
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("base endpoint port must be numeric".to_owned());
    }
    port.parse::<NonZeroU16>()
        .map_err(|_| "base endpoint port must be between 1 and 65535".to_owned())
}

fn valid_hostname(hostname: &str) -> bool {
    !hostname.is_empty()
        && hostname
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
}

pub fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}
