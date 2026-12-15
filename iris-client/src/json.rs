#[cfg(test)]
mod tests;

use serde::de::DeserializeOwned;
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

pub fn nullable_elements<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let elements = Option::<Vec<Option<T>>>::deserialize(deserializer)?;
    Ok(elements
        .unwrap_or_default()
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect())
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
        let frame_end = self.position + bytes.len();
        let mut remaining = bytes.iter().copied();
        loop {
            let next = match self.mode {
                Mode::Text => remaining.find(|&byte| matches!(byte, b'"' | b'\\')),
                _ => remaining.next(),
            };
            self.position = frame_end - remaining.len();
            if let Some(end) = self.step(next?) {
                return Some(end);
            }
        }
    }

    fn step(&mut self, byte: u8) -> Option<usize> {
        match self.mode {
            Mode::Leading => {
                self.start(byte);
                None
            }
            Mode::Scalar => {
                (is_space(byte) || b"{}[],:\"".contains(&byte)).then_some(self.position - 1)
            }
            Mode::Structure => self.step_structure(byte),
            Mode::Text => self.step_text(byte),
            Mode::Escape => {
                self.mode = Mode::Text;
                None
            }
        }
    }

    const fn start(&mut self, byte: u8) {
        if is_space(byte) {
            return;
        }
        self.mode = match byte {
            b'{' | b'[' => {
                self.depth = 1;
                Mode::Structure
            }
            b'"' => Mode::Text,
            _ => Mode::Scalar,
        };
    }

    const fn step_structure(&mut self, byte: u8) -> Option<usize> {
        match byte {
            b'"' => self.mode = Mode::Text,
            b'{' | b'[' => self.depth += 1,
            b'}' | b']' => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 0 {
                    return Some(self.position);
                }
            }
            _ => {}
        }
        None
    }

    const fn step_text(&mut self, byte: u8) -> Option<usize> {
        match byte {
            b'\\' => self.mode = Mode::Escape,
            b'"' if self.depth == 0 => return Some(self.position),
            b'"' => self.mode = Mode::Structure,
            _ => {}
        }
        None
    }
}
