#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

use crate::error::Error;

pub const MAX_MIME_BYTES: usize = 128;

pub type SplitMediaType<'a> = (&'a str, &'a str, &'a str);

pub const fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

pub fn is_token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(is_tchar)
}

pub fn consume_token(value: &str) -> (&str, &str) {
    let end = value
        .bytes()
        .position(|byte| !is_tchar(byte))
        .unwrap_or(value.len());
    value.split_at(end)
}

pub fn parse_media_type(value: &str) -> Option<SplitMediaType<'_>> {
    let (head, rest) = value.split_once(';').map_or((value, ""), |(head, tail)| {
        (head, &value[head.len()..head.len() + 1 + tail.len()])
    });
    let base = head.trim();
    let (top, subtype) = base.split_once('/')?;
    (is_token(top) && is_token(subtype)).then_some((top, subtype, rest))
}

pub fn normalize_mime(value: &str) -> Result<String, Error> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_MIME_BYTES || trimmed.contains(';') {
        return Err(Error::invalid_input(format!(
            "iris: invalid media content type {value:?}"
        )));
    }
    let Some((top, subtype)) = trimmed.split_once('/') else {
        return Err(Error::invalid_input(format!(
            "iris: invalid media content type {value:?}"
        )));
    };
    if !is_token(top) || !is_token(subtype) {
        return Err(Error::invalid_input(format!(
            "iris: invalid media content type {value:?}"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MediaContentType(Cow<'static, str>);

impl MediaContentType {
    pub(crate) const fn from_static(value: &'static str) -> Self {
        Self(Cow::Borrowed(value))
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        normalize_mime(value).map(|normalized| Self(Cow::Owned(normalized)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for MediaContentType {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for MediaContentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<&str> for MediaContentType {
    type Error = Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl FromStr for MediaContentType {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl Serialize for MediaContentType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
