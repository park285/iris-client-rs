#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt;

use crate::error::ErrorKind;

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

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Pair<'a> {
    key: Cow<'a, str>,
    value: Option<Cow<'a, str>>,
}

#[derive(Default)]
pub struct Query<'a> {
    pairs: Vec<Pair<'a>>,
}

impl<'a> Query<'a> {
    pub fn push(&mut self, key: &'a str, value: impl Into<Cow<'a, str>>) {
        self.pairs.push(Pair {
            key: encode(Cow::Borrowed(key)),
            value: Some(encode(value.into())),
        });
    }

    pub fn append_to(mut self, path: String) -> String {
        self.pairs.sort_unstable();
        self.render(path)
    }

    fn parse(raw: &'a str) -> Result<Self, TargetError> {
        let mut pairs = Vec::new();
        for pair in raw.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (key, Some(component(value)?)),
                None => (pair, None),
            };
            pairs.push(Pair {
                key: component(key)?,
                value,
            });
        }
        pairs.sort_unstable();
        Ok(Self { pairs })
    }

    fn render(self, mut path: String) -> String {
        let additional = self
            .pairs
            .iter()
            .map(|pair| 1 + pair.key.len() + pair.value.as_ref().map_or(0, |value| 1 + value.len()))
            .sum();
        path.reserve(additional);
        for (index, pair) in self.pairs.into_iter().enumerate() {
            path.push(if index == 0 { '?' } else { '&' });
            path.push_str(&pair.key);
            if let Some(value) = pair.value {
                path.push('=');
                path.push_str(&value);
            }
        }
        path
    }
}

pub fn canonical_target(target: &str) -> Result<Cow<'_, str>, TargetError> {
    canonicalize(target, false)
}

pub fn canonical_request_target(target: &str) -> Result<Cow<'_, str>, TargetError> {
    canonicalize(target, true)
}

fn canonicalize(target: &str, reject_duplicates: bool) -> Result<Cow<'_, str>, TargetError> {
    let Some((path, raw)) = target.split_once('?') else {
        return Ok(Cow::Borrowed(target));
    };
    let query = Query::parse(raw)?;
    if query.pairs.is_empty() {
        return Ok(Cow::Borrowed(path));
    }
    if reject_duplicates && query.pairs.array_windows().any(|[a, b]| a.key == b.key) {
        return Err(TargetError::DuplicateQueryKey);
    }
    Ok(Cow::Owned(query.render(path.to_owned())))
}

fn component(raw: &str) -> Result<Cow<'_, str>, TargetError> {
    let value = if raw.as_bytes().contains(&b'%') {
        Cow::Owned(decode_strict(raw).ok_or(TargetError::MalformedQuery)?)
    } else {
        Cow::Borrowed(raw)
    };
    Ok(encode(value))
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

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

const fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

fn encode(value: Cow<'_, str>) -> Cow<'_, str> {
    let Some(first) = value.bytes().position(|byte| !unreserved(byte)) else {
        return value;
    };
    let (head, tail) = value.split_at(first);
    let mut output = String::with_capacity(head.len() + 3 * tail.len());
    output.push_str(head);
    for byte in tail.bytes() {
        if unreserved(byte) {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(UPPER_HEX[usize::from(byte >> 4)]));
            output.push(char::from(UPPER_HEX[usize::from(byte & 15)]));
        }
    }
    Cow::Owned(output)
}
