#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::cmp::Ordering;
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

impl Pair<'_> {
    fn encoded_len(&self) -> usize {
        1 + self.key.len() + self.value.as_ref().map_or(0, |value| 1 + value.len())
    }

    fn append_to(&self, path: &mut String, separator: char) {
        path.push(separator);
        path.push_str(&self.key);
        if let Some(value) = &self.value {
            path.push('=');
            path.push_str(value);
        }
    }
}

pub fn build_target(path: &[&str], fields: &[(&'static str, Option<&str>)]) -> String {
    debug_assert!(fields.array_windows().all(|[a, b]| a.0 < b.0));
    debug_assert!(fields.iter().all(|(key, _)| key.bytes().all(unreserved)));
    let fields = fields
        .iter()
        .filter_map(|&(key, value)| value.map(|value| (key, value)));
    let path_len = path.iter().map(|part| part.len()).sum::<usize>();
    let query_len = fields
        .clone()
        .map(|(key, value)| {
            let escaped = value.bytes().filter(|&byte| !unreserved(byte)).count();
            2 + key.len() + value.len() + 2 * escaped
        })
        .sum::<usize>();
    let mut target = String::with_capacity(path_len + query_len);
    for part in path {
        target.push_str(part);
    }
    for (index, (key, value)) in fields.enumerate() {
        target.push(if index == 0 { '?' } else { '&' });
        target.push_str(key);
        target.push('=');
        push_encoded(&mut target, value);
    }
    target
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
    if raw.is_empty() {
        return Ok(Cow::Borrowed(path));
    }
    let mut previous: Option<(&str, Option<&str>)> = None;
    let mut remaining = Some(raw);
    while let Some(suffix) = remaining {
        let (part, rest) = split_field(suffix, '&');
        let (key, value) = split_field(part, '=');
        let normalized_key = component(key)?;
        let prefix = &raw[..raw.len() - suffix.len()];
        if reject_duplicates
            && !part.is_empty()
            && let Some((last, _)) = previous
            && repeats_key(prefix, last, &normalized_key)
        {
            validate_escapes(&suffix[key.len()..])?;
            return Err(TargetError::DuplicateQueryKey);
        }
        let normalized_value = value.map(component).transpose()?;
        if part.is_empty()
            || matches!(normalized_key, Cow::Owned(_))
            || matches!(normalized_value, Some(Cow::Owned(_)))
            || previous.is_some_and(|last| last > (key, value))
        {
            let pair = Pair {
                key: normalized_key,
                value: normalized_value,
            };
            return rebuild_query(path, prefix, pair, rest, reject_duplicates);
        }
        previous = Some((key, value));
        remaining = rest;
    }
    Ok(Cow::Borrowed(target))
}

fn rebuild_query<'a>(
    path: &'a str,
    prefix: &'a str,
    first: Pair<'a>,
    rest: Option<&'a str>,
    reject_duplicates: bool,
) -> Result<Cow<'a, str>, TargetError> {
    if prefix.is_empty() && rest.is_none() {
        let mut output = String::with_capacity(path.len() + first.encoded_len());
        output.push_str(path);
        first.append_to(&mut output, '?');
        return Ok(Cow::Owned(output));
    }
    let mut pairs: Vec<_> = prefix
        .split_terminator('&')
        .map(|part| {
            let (key, value) = split_field(part, '=');
            Pair {
                key: Cow::Borrowed(key),
                value: value.map(Cow::Borrowed),
            }
        })
        .collect();
    if !first.key.is_empty() || first.value.is_some() {
        pairs.push(first);
    }
    for part in rest
        .unwrap_or_default()
        .split('&')
        .filter(|part| !part.is_empty())
    {
        let (key, value) = split_field(part, '=');
        pairs.push(Pair {
            key: component(key)?,
            value: value.map(component).transpose()?,
        });
    }
    if pairs.is_empty() {
        return Ok(Cow::Borrowed(path));
    }
    pairs.sort_unstable();
    if reject_duplicates && pairs.array_windows().any(|[a, b]| a.key == b.key) {
        return Err(TargetError::DuplicateQueryKey);
    }
    let query_len = pairs.iter().map(Pair::encoded_len).sum::<usize>();
    let mut output = String::with_capacity(path.len() + query_len);
    output.push_str(path);
    for (index, pair) in pairs.iter().enumerate() {
        pair.append_to(&mut output, if index == 0 { '?' } else { '&' });
    }
    Ok(Cow::Owned(output))
}

fn split_field(raw: &str, separator: char) -> (&str, Option<&str>) {
    match raw.split_once(separator) {
        Some((head, tail)) => (head, Some(tail)),
        None => (raw, None),
    }
}

fn repeats_key(prefix: &str, last: &str, key: &str) -> bool {
    match key.cmp(last) {
        Ordering::Greater => false,
        Ordering::Equal => true,
        Ordering::Less => prefix
            .split_terminator('&')
            .any(|part| split_field(part, '=').0 == key),
    }
}

fn component(raw: &str) -> Result<Cow<'_, str>, TargetError> {
    let mut tail = raw.as_bytes();
    while let Some((block, rest)) = tail.split_first_chunk::<16>()
        && block.iter().copied().all(unreserved)
    {
        tail = rest;
    }
    let Some(offset) = tail.iter().position(|&byte| !unreserved(byte)) else {
        return Ok(Cow::Borrowed(raw));
    };
    let first = raw.len() - tail.len() + offset;
    let tail = &tail[offset..];
    if !tail.contains(&b'%') {
        return Ok(Cow::Owned(encode_from(raw, first)));
    }
    decode_escapes(raw, first)
}

fn validate_escapes(mut raw: &str) -> Result<(), TargetError> {
    while let Some(first) = raw.find('%') {
        let escaped = &raw[first..];
        let (field, rest) = escaped.split_once(['&', '=']).unwrap_or((escaped, ""));
        decode_escapes(field, 0)?;
        raw = rest;
    }
    Ok(())
}

fn decode_escapes(raw: &str, first: usize) -> Result<Cow<'_, str>, TargetError> {
    let mut bytes = raw.as_bytes()[first..].iter();
    let mut decoded = [0_u8; 256];
    let mut octet_mask = 0_u8;
    let mut filled = 0;
    let mut output = None;
    while let Some(&byte) = bytes.next() {
        let (octet, canonical, width) = if byte == b'%' {
            let high = *bytes.next().ok_or(TargetError::MalformedQuery)?;
            let low = *bytes.next().ok_or(TargetError::MalformedQuery)?;
            let octet = (hex_value(high)? << 4) | hex_value(low)?;
            let canonical =
                !unreserved(octet) && !high.is_ascii_lowercase() && !low.is_ascii_lowercase();
            (octet, canonical, 3)
        } else {
            let plain = unreserved(byte);
            if plain && output.is_none() {
                let rest = bytes.as_slice();
                let offset = rest
                    .iter()
                    .position(|&b| !unreserved(b))
                    .unwrap_or(rest.len());
                bytes = rest[offset..].iter();
            }
            (byte, plain, 1)
        };
        if !canonical && output.is_none() {
            let prefix = raw.len() - bytes.len() - width;
            let capacity = if width == 3 {
                raw.len()
            } else {
                prefix + 3 * (bytes.len() + 1)
            };
            let mut value = String::with_capacity(capacity);
            value.push_str(&raw[..prefix]);
            output = Some(value);
        }
        if let Some(value) = &mut output {
            push_encoded_byte(value, octet);
        }
        octet_mask |= octet;
        decoded[filled] = octet;
        filled += 1;
        if filled == decoded.len() {
            filled = match std::str::from_utf8(&decoded) {
                Ok(_) => 0,
                Err(error) if error.error_len().is_none() => {
                    decoded.copy_within(error.valid_up_to().., 0);
                    decoded.len() - error.valid_up_to()
                }
                Err(_) => return Err(TargetError::MalformedQuery),
            };
        }
    }
    if !octet_mask.is_ascii() {
        std::str::from_utf8(&decoded[..filled]).map_err(|_| TargetError::MalformedQuery)?;
    }
    Ok(output.map_or(Cow::Borrowed(raw), Cow::Owned))
}

const fn hex_value(byte: u8) -> Result<u8, TargetError> {
    const DIGITS: [u8; 256] = {
        let mut table = [u8::MAX; 256];
        let mut digit = 0_u8;
        while digit < 16 {
            let symbol = UPPER_HEX[digit as usize];
            table[symbol as usize] = digit;
            table[symbol.to_ascii_lowercase() as usize] = digit;
            digit += 1;
        }
        table
    };
    match DIGITS[byte as usize] {
        u8::MAX => Err(TargetError::MalformedQuery),
        value => Ok(value),
    }
}

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

const fn unreserved(byte: u8) -> bool {
    const UNRESERVED: [bool; 256] = {
        let mut table = [false; 256];
        let mut byte = 0_u8;
        while byte.is_ascii() {
            table[byte as usize] =
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
            byte += 1;
        }
        table
    };
    UNRESERVED[byte as usize]
}

fn encode_from(value: &str, first: usize) -> String {
    let (head, tail) = value.split_at(first);
    let mut output = String::with_capacity(head.len() + 3 * tail.len());
    output.push_str(head);
    push_encoded(&mut output, tail);
    output
}

fn push_encoded(output: &mut String, value: &str) {
    for byte in value.bytes() {
        push_encoded_byte(output, byte);
    }
}

fn push_encoded_byte(output: &mut String, byte: u8) {
    if unreserved(byte) {
        output.push(char::from(byte));
    } else {
        output.push('%');
        output.push(char::from(UPPER_HEX[usize::from(byte >> 4)]));
        output.push(char::from(UPPER_HEX[usize::from(byte & 15)]));
    }
}
