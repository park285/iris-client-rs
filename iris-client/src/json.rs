#[cfg(test)]
mod tests;

use std::fmt;

use serde::de::{DeserializeOwned, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::error::Error;

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    jsonv::Syntax::STRICT.from_bytes(bytes).map_err(Error::json)
}

#[cfg(test)]
pub fn decode_str<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    jsonv::Syntax::STRICT.from_str(text).map_err(Error::json)
}

pub fn decode_validated<T: DeserializeOwned>(raw: &jsonv::RawJson) -> Result<T, Error> {
    raw.decode(jsonv::Syntax::STRICT).map_err(Error::json)
}

#[cfg(test)]
pub fn validate_bytes(bytes: &[u8]) -> Result<(), Error> {
    jsonv::Syntax::STRICT
        .validate_bytes(bytes)
        .map_err(Error::json)
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes the field by reference"
)]
pub const fn is_zero(value: &i64) -> bool {
    *value == 0
}

struct NullableElements<T>(Vec<T>);

impl<'de, T: Default + Deserialize<'de>> Deserialize<'de> for NullableElements<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(Self(Vec::new()))
    }
}

impl<'de, T: Default + Deserialize<'de>> Visitor<'de> for NullableElements<T> {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self, A::Error> {
        while let Some(item) = seq.next_element::<Option<T>>()? {
            self.0.push(item.unwrap_or_default());
        }
        Ok(self)
    }
}

pub fn nullable_elements<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let elements = Option::<NullableElements<T>>::deserialize(deserializer)?;
    Ok(elements.map_or_else(Vec::new, |items| items.0))
}

pub fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

pub const fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

#[expect(
    clippy::needless_bitwise_bool,
    reason = "short-circuit operators keep marker_mask from being vectorized"
)]
const fn is_marker(byte: u8) -> bool {
    let brace = byte | (b'{' ^ b'[');
    (byte == b'"') | (byte == b'\\') | (brace == b'{') | (brace == b'}')
}

fn marker_mask(block: &[u8; 16]) -> u16 {
    let mut markers = 0;
    for (offset, &byte) in block.iter().enumerate() {
        markers |= u16::from(is_marker(byte)) << offset;
    }
    markers
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Leading,
    Scalar,
    Structure,
    Text,
    Escape,
}

#[derive(Debug, Default)]
pub struct ValueScanner {
    position: usize,
    depth: usize,
    mode: Mode,
}

impl ValueScanner {
    pub fn feed(&mut self, bytes: &[u8]) -> Option<usize> {
        let mut remaining = bytes;
        loop {
            let (end, rest) = if matches!(self.mode, Mode::Structure | Mode::Text)
                && let Some((block, rest)) = remaining.split_first_chunk()
            {
                (self.feed_block(block), rest)
            } else {
                let (&byte, rest) = remaining.split_first()?;
                self.position += 1;
                (self.step(byte), rest)
            };
            if end.is_some() {
                return end;
            }
            remaining = rest;
        }
    }

    fn feed_block(&mut self, block: &[u8; 16]) -> Option<usize> {
        let start = self.position;
        let mut markers = marker_mask(block);
        while markers != 0 {
            let offset = markers.trailing_zeros() as usize;
            self.position = start + offset + 1;
            if let Some(end) = self.step(block[offset]) {
                return Some(end);
            }
            markers &= markers - 1;
            if self.mode == Mode::Escape {
                let escaped_byte = 0b10 << offset;
                markers |= escaped_byte;
            }
        }
        self.position = start + block.len();
        None
    }

    fn step(&mut self, byte: u8) -> Option<usize> {
        match self.mode {
            Mode::Leading => match byte {
                b'{' | b'[' => {
                    self.depth = 1;
                    self.mode = Mode::Structure;
                }
                b'"' => self.mode = Mode::Text,
                _ if is_space(byte) => {}
                _ => self.mode = Mode::Scalar,
            },
            Mode::Scalar => {
                return (is_space(byte) || b"{}[],:\"".contains(&byte))
                    .then_some(self.position - 1);
            }
            Mode::Structure => match byte {
                b'"' => self.mode = Mode::Text,
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' => {
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        return Some(self.position);
                    }
                }
                _ => {}
            },
            Mode::Text => match byte {
                b'\\' => self.mode = Mode::Escape,
                b'"' if self.depth == 0 => return Some(self.position),
                b'"' => self.mode = Mode::Structure,
                _ => {}
            },
            Mode::Escape => self.mode = Mode::Text,
        }
        None
    }
}
