#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::Error;
use crate::hmac::{MAX_MESSAGE_ID_BYTES, normalize_message_id};
use crate::json::{self, is_zero, nullable, nullable_elements};

const MAX_TEXT_CHARS: usize = 16_000;
const MAX_FIELD_CHARS: usize = 256;
const MAX_ORIGIN_CHARS: usize = 64;
const MAX_ATTACHMENT_CHARS: usize = 65_536;
const MAX_EVENT_PAYLOAD_BYTES: usize = 256 << 10;
const INVALID_REQUEST: &str = "iris webhook: invalid webhook request";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EventPayload(Arc<jsonv::RawJson>);

impl<'de> Deserialize<'de> for EventPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        jsonv::RawJson::deserialize(deserializer).map(|raw| Self(Arc::new(raw)))
    }
}

impl EventPayload {
    pub fn from_json(json: impl AsRef<str>) -> Result<Self, Error> {
        jsonv::Syntax::STRICT
            .from_str::<jsonv::RawJson>(json.as_ref())
            .map(|raw| Self(Arc::new(raw)))
            .map_err(Error::json)
    }

    pub fn get(&self) -> &str {
        self.0.as_str()
    }

    pub(crate) fn raw(&self) -> &jsonv::RawJson {
        &self.0
    }
}

impl Serialize for EventPayload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let raw: &serde_json::value::RawValue =
            serde_json::from_str(self.get()).map_err(serde::ser::Error::custom)?;
        raw.serialize(serializer)
    }
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookMention {
    #[serde(deserialize_with = "nullable")]
    pub user_id: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub nickname: String,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "nullable_elements"
    )]
    pub at: Vec<i64>,
    #[serde(skip_serializing_if = "is_zero", deserialize_with = "nullable")]
    pub len: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebhookRequest {
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub route: String,
    #[serde(deserialize_with = "nullable")]
    pub message_id: String,
    #[serde(skip_serializing_if = "is_zero", deserialize_with = "nullable")]
    pub source_log_id: i64,
    #[serde(skip_serializing_if = "is_zero", deserialize_with = "nullable")]
    pub source_created_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_source_log_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_generation_id: Option<i64>,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub source_account_id: String,
    #[serde(deserialize_with = "nullable")]
    pub text: String,
    #[serde(deserialize_with = "nullable")]
    pub room: String,
    #[serde(deserialize_with = "nullable")]
    pub sender: String,
    #[serde(deserialize_with = "nullable")]
    pub user_id: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub chat_log_id: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub room_type: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub room_link_id: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_scope: Option<i64>,
    #[serde(
        rename = "type",
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub message_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_mine: Option<bool>,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub origin: String,
    #[serde(
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    pub attachment: String,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "nullable_elements"
    )]
    pub mentions: Vec<WebhookMention>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub event_payload: Option<EventPayload>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageJson {
    pub user_id: String,
    pub message_type: String,
    pub route: String,
    pub message_id: String,
    pub chat_log_id: String,
    pub room_type: String,
    pub room_link_id: String,
    pub source_log_id: Option<i64>,
    pub source_created_at_ms: i64,
    pub raw_source_log_id: Option<i64>,
    pub source_generation_id: Option<i64>,
    pub source_account_id: String,
    pub thread_id: Option<String>,
    pub thread_scope: Option<i64>,
    pub is_mine: Option<bool>,
    pub origin: String,
    pub attachment: String,
    pub mentions: Vec<WebhookMention>,
    pub event_payload: Option<EventPayload>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub msg: String,
    pub room: String,
    pub sender: Option<String>,
    pub json: MessageJson,
}

#[derive(Debug)]
pub(super) enum ParseFailure {
    Decode(Error),
    Invalid,
    InvalidMessageId,
}

impl fmt::Display for ParseFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(_) => f.write_str("decode webhook request"),
            Self::Invalid => f.write_str(INVALID_REQUEST),
            Self::InvalidMessageId => write!(f, "{INVALID_REQUEST}: messageId"),
        }
    }
}

impl std::error::Error for ParseFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(error) => Some(error),
            Self::Invalid | Self::InvalidMessageId => None,
        }
    }
}

fn within(value: &str, limit: usize) -> bool {
    value.len() <= limit
        || (value.len() <= char::MAX.len_utf8() * limit && value.chars().count() <= limit)
}

fn has_content(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_graphic) || !value.trim_start().is_empty()
}

fn required(value: &str) -> bool {
    within(value, MAX_FIELD_CHARS) && has_content(value)
}

impl WebhookRequest {
    fn has_valid_metadata(&self) -> bool {
        [
            &self.sender,
            &self.route,
            &self.source_account_id,
            &self.chat_log_id,
            &self.room_type,
            &self.room_link_id,
            &self.thread_id,
            &self.message_type,
        ]
        .into_iter()
        .all(|value| within(value, MAX_FIELD_CHARS))
            && within(&self.origin, MAX_ORIGIN_CHARS)
            && within(&self.attachment, MAX_ATTACHMENT_CHARS)
            && self
                .event_payload
                .as_ref()
                .is_none_or(|payload| payload.get().len() <= MAX_EVENT_PAYLOAD_BYTES)
            && self
                .mentions
                .iter()
                .all(|mention| has_content(&mention.user_id))
    }

    fn validate(&self) -> Result<&str, ParseFailure> {
        if !within(&self.text, MAX_TEXT_CHARS)
            || (!has_content(&self.text) && !has_content(&self.message_type))
            || !required(&self.room)
            || !required(&self.user_id)
        {
            return Err(ParseFailure::Invalid);
        }
        let id = normalize_message_id(&self.message_id).ok_or(ParseFailure::Invalid)?;
        if !self.has_valid_metadata() {
            return Err(ParseFailure::Invalid);
        }
        if id.is_empty() {
            return Err(ParseFailure::InvalidMessageId);
        }
        Ok(id)
    }
}

pub(super) fn parse_request(body: &[u8]) -> Result<WebhookRequest, ParseFailure> {
    let mut request: WebhookRequest = json::decode(body).map_err(ParseFailure::Decode)?;
    let normalized = request.validate()?;
    if normalized.len() != request.message_id.len() {
        if request.message_id.capacity() > MAX_MESSAGE_ID_BYTES {
            request.message_id = normalized.to_owned();
        } else {
            trim_in_place(&mut request.message_id);
        }
    }
    Ok(request)
}

pub fn decode_message(body: &[u8]) -> Result<Message, Error> {
    parse_request(body)
        .map(build_message)
        .map_err(Error::foreign)
}

fn trim_in_place(value: &mut String) {
    if value.is_empty() {
        return;
    }
    value.truncate(value.trim_end().len());
    let leading = value.len() - value.trim_start().len();
    if leading != 0 {
        value.drain(..leading);
    }
}

pub(super) fn trimmed(mut value: String) -> String {
    trim_in_place(&mut value);
    value
}

fn non_empty(value: String) -> Option<String> {
    Some(trimmed(value)).filter(|value| !value.is_empty())
}

pub(super) fn build_message(mut request: WebhookRequest) -> Message {
    for mention in &mut request.mentions {
        trim_in_place(&mut mention.user_id);
        trim_in_place(&mut mention.nickname);
    }
    Message {
        msg: request.text,
        room: request.room,
        sender: non_empty(request.sender),
        json: MessageJson {
            message_type: trimmed(request.message_type),
            route: trimmed(request.route),
            message_id: request.message_id,
            chat_log_id: trimmed(request.chat_log_id),
            room_type: trimmed(request.room_type),
            room_link_id: trimmed(request.room_link_id),
            source_log_id: (request.source_log_id != 0).then_some(request.source_log_id),
            source_created_at_ms: request.source_created_at_ms,
            raw_source_log_id: request.raw_source_log_id,
            source_generation_id: request.source_generation_id,
            source_account_id: trimmed(request.source_account_id),
            thread_id: non_empty(request.thread_id),
            thread_scope: request.thread_scope,
            is_mine: request.is_mine,
            origin: trimmed(request.origin),
            mentions: request.mentions,
            user_id: request.user_id,
            attachment: request.attachment,
            event_payload: request.event_payload,
        },
    }
}
