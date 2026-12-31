use std::fmt;
use std::num::NonZeroU32;

use bytes::Bytes;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::Error;
use crate::hmac::sha256_hex_into;
use crate::json::nullable;
use crate::mime::MediaContentType;
use crate::receipt::ClientRequestId;

pub(super) const MAX_SINGLE_FILE_BYTES: usize = 30 * 1024 * 1024;
const MAX_FILE_NAME_BYTES: usize = 255;
const MAX_FILE_MIME_BYTES: usize = 127;

fn validate_file_name(file_name: &str) -> Result<(), Error> {
    let invalid = file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.len() > MAX_FILE_NAME_BYTES
        || file_name
            .chars()
            .any(|character| character.is_control() || "/\\\";".contains(character));
    if invalid {
        return Err(Error::invalid_input("iris: invalid file name"));
    }
    Ok(())
}

fn normalize_file_content_type(content_type: &str) -> Result<MediaContentType, Error> {
    let parsed = MediaContentType::parse(content_type)?;
    if parsed.as_str().len() > MAX_FILE_MIME_BYTES {
        return Err(Error::invalid_input(format!(
            "iris: invalid file content type {content_type:?}"
        )));
    }
    Ok(parsed)
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MentionUserId {
    Text(String),
    Number(i64),
}

impl Default for MentionUserId {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl MentionUserId {
    pub(crate) fn normalized(self) -> Result<Self, String> {
        match self {
            Self::Text(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Err("iris: mention userId must not be blank".to_owned());
                }
                if trimmed.len() == text.len() {
                    Ok(Self::Text(text))
                } else {
                    Ok(Self::Text(trimmed.to_owned()))
                }
            }
            Self::Number(number) if number <= 0 => Err(format!(
                "iris: mention userId must be positive, got {number}"
            )),
            Self::Number(number) => Ok(Self::Number(number)),
        }
    }
}

impl Serialize for MentionUserId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::Number(number) => serializer.serialize_i64(*number),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplyMention {
    user_id: MentionUserId,
    #[serde(skip_serializing_if = "String::is_empty")]
    nickname: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    at: Vec<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    len: Option<NonZeroU32>,
}

impl ReplyMention {
    pub fn by_nickname(user_id: MentionUserId, nickname: impl Into<String>) -> Result<Self, Error> {
        Self::new(user_id, nickname, Vec::new(), None)
    }

    pub fn by_range(
        user_id: MentionUserId,
        at: Vec<NonZeroU32>,
        len: NonZeroU32,
    ) -> Result<Self, Error> {
        Self::new(user_id, String::new(), at, Some(len))
    }

    pub fn new(
        user_id: MentionUserId,
        nickname: impl Into<String>,
        at: Vec<NonZeroU32>,
        len: Option<NonZeroU32>,
    ) -> Result<Self, Error> {
        let user_id = user_id.normalized().map_err(Error::invalid_input)?;
        let nickname = nickname.into();
        let has_nickname = !nickname.trim().is_empty();
        if !at.is_empty() && len.is_none() {
            return Err(Error::invalid_input(
                "iris: mention len must be positive when at is non-empty",
            ));
        }
        if at.is_empty() && len.is_some() {
            return Err(Error::invalid_input(
                "iris: mention at must not be empty when len is set",
            ));
        }
        if !has_nickname && at.is_empty() {
            return Err(Error::invalid_input(
                "iris: mention requires nickname or at/len",
            ));
        }
        Ok(Self {
            user_id,
            nickname,
            at,
            len,
        })
    }

    pub const fn user_id(&self) -> &MentionUserId {
        &self.user_id
    }

    pub fn nickname(&self) -> &str {
        &self.nickname
    }

    pub fn at(&self) -> &[NonZeroU32] {
        &self.at
    }

    pub const fn len(&self) -> Option<NonZeroU32> {
        self.len
    }
}

#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplyFile {
    file_name: String,
    content_type: MediaContentType,
    data: Bytes,
}

impl ReplyFile {
    pub fn new(
        file_name: impl Into<String>,
        content_type: impl AsRef<str>,
        data: impl Into<Bytes>,
    ) -> Result<Self, Error> {
        let content_type = normalize_file_content_type(content_type.as_ref())
            .map_err(|error| error.context("normalize content type"))?;
        Self::from_media_type(file_name, content_type, data)
    }

    pub fn from_media_type(
        file_name: impl Into<String>,
        content_type: MediaContentType,
        data: impl Into<Bytes>,
    ) -> Result<Self, Error> {
        let file_name = file_name.into();
        let data = data.into();
        if data.is_empty() {
            return Err(Error::invalid_input("iris: file payload is empty"));
        }
        if data.len() > MAX_SINGLE_FILE_BYTES {
            return Err(Error::invalid_input(format!(
                "iris: file payload exceeds {MAX_SINGLE_FILE_BYTES} bytes"
            )));
        }
        if content_type.as_str().len() > MAX_FILE_MIME_BYTES {
            return Err(Error::invalid_input(format!(
                "iris: invalid file content type {:?}",
                content_type.as_str()
            )));
        }
        validate_file_name(&file_name).map_err(|error| error.context("validate file name"))?;
        Ok(Self {
            file_name,
            content_type,
            data,
        })
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    pub const fn content_type(&self) -> &MediaContentType {
        &self.content_type
    }

    pub const fn data(&self) -> &Bytes {
        &self.data
    }
}

impl fmt::Debug for ReplyFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplyFile")
            .field("file_name", &self.file_name)
            .field("content_type", &self.content_type)
            .field("byte_length", &self.data.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplyMeta {
    pub client_request_id: Option<ClientRequestId>,
    pub thread_id: Option<String>,
}

impl ReplyMeta {
    pub const fn new() -> Self {
        Self {
            client_request_id: None,
            thread_id: None,
        }
    }

    #[must_use]
    pub fn with_client_request_id(mut self, id: ClientRequestId) -> Self {
        self.client_request_id = Some(id);
        self
    }

    #[must_use]
    pub fn with_thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.thread_id = Some(thread_id.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextOptions {
    pub meta: ReplyMeta,
    pub mentions: Vec<ReplyMention>,
}

impl TextOptions {
    pub const fn new() -> Self {
        Self {
            meta: ReplyMeta::new(),
            mentions: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_meta(mut self, meta: ReplyMeta) -> Self {
        self.meta = meta;
        self
    }

    #[must_use]
    pub fn with_client_request_id(mut self, id: ClientRequestId) -> Self {
        self.meta.client_request_id = Some(id);
        self
    }

    #[must_use]
    pub fn with_thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.meta.thread_id = Some(thread_id.into());
        self
    }

    #[must_use]
    pub fn with_mentions(mut self, mentions: Vec<ReplyMention>) -> Self {
        self.mentions = mentions;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImageOptions {
    pub meta: ReplyMeta,
    pub content_type: Option<MediaContentType>,
}

impl ImageOptions {
    pub const fn new() -> Self {
        Self {
            meta: ReplyMeta::new(),
            content_type: None,
        }
    }

    #[must_use]
    pub fn with_meta(mut self, meta: ReplyMeta) -> Self {
        self.meta = meta;
        self
    }

    #[must_use]
    pub fn with_client_request_id(mut self, id: ClientRequestId) -> Self {
        self.meta.client_request_id = Some(id);
        self
    }

    #[must_use]
    pub fn with_thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.meta.thread_id = Some(thread_id.into());
        self
    }

    #[must_use]
    pub fn with_content_type(mut self, content_type: MediaContentType) -> Self {
        self.content_type = Some(content_type);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileOptions {
    pub meta: ReplyMeta,
}

impl FileOptions {
    pub const fn new() -> Self {
        Self {
            meta: ReplyMeta::new(),
        }
    }

    #[must_use]
    pub fn with_meta(mut self, meta: ReplyMeta) -> Self {
        self.meta = meta;
        self
    }

    #[must_use]
    pub fn with_client_request_id(mut self, id: ClientRequestId) -> Self {
        self.meta.client_request_id = Some(id);
        self
    }

    #[must_use]
    pub fn with_thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.meta.thread_id = Some(thread_id.into());
        self
    }
}

impl From<ReplyMeta> for FileOptions {
    fn from(meta: ReplyMeta) -> Self {
        Self { meta }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplyPayload<'a> {
    Text {
        text: &'a str,
        mentions: &'a [ReplyMention],
    },
    RichText {
        markdown: &'a str,
        mentions: &'a [ReplyMention],
    },
    Image {
        data: Bytes,
        content_type: Option<MediaContentType>,
    },
    MultipleImages {
        images: &'a [Bytes],
    },
    File {
        file: &'a ReplyFile,
    },
}

impl<'a> ReplyPayload<'a> {
    pub(crate) const IMAGE_KIND: &'static str = "image";

    pub const fn text(text: &'a str, mentions: &'a [ReplyMention]) -> Self {
        Self::Text { text, mentions }
    }

    pub const fn rich_text(markdown: &'a str, mentions: &'a [ReplyMention]) -> Self {
        Self::RichText { markdown, mentions }
    }

    pub const fn image(data: Bytes, content_type: Option<MediaContentType>) -> Self {
        Self::Image { data, content_type }
    }

    pub const fn multiple_images(images: &'a [Bytes]) -> Self {
        Self::MultipleImages { images }
    }

    pub const fn file(file: &'a ReplyFile) -> Self {
        Self::File { file }
    }

    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::RichText { .. } => "richtext",
            Self::Image { .. } => Self::IMAGE_KIND,
            Self::MultipleImages { .. } => "image_multiple",
            Self::File { .. } => "file",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReplyState {
    Queued,
    Preparing,
    Prepared,
    Sending,
    HandoffCompleted,
    Failed,
    OutcomeUnknown,
    Unknown(String),
}

impl Default for ReplyState {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl ReplyState {
    fn known(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "preparing" => Some(Self::Preparing),
            "prepared" => Some(Self::Prepared),
            "sending" => Some(Self::Sending),
            "outcome_unknown" => Some(Self::OutcomeUnknown),
            "handoff_completed" => Some(Self::HandoffCompleted),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub const fn is_pending(&self) -> bool {
        matches!(
            crate::classify_reply_status(self),
            crate::ReplyStatusClass::Pending
        )
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Prepared => "prepared",
            Self::Sending => "sending",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::HandoffCompleted => "handoff_completed",
            Self::Failed => "failed",
            Self::Unknown(value) => value,
        }
    }
}

impl fmt::Display for ReplyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for ReplyState {
    fn from(value: &str) -> Self {
        Self::known(value).unwrap_or_else(|| Self::Unknown(value.to_owned()))
    }
}

impl From<String> for ReplyState {
    fn from(value: String) -> Self {
        Self::known(&value).unwrap_or(Self::Unknown(value))
    }
}

impl Serialize for ReplyState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ReplyState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Debug)]
pub struct ReplyRequest<'a> {
    pub client_request_id: Option<&'a str>,
    pub kind: &'a str,
    pub room: &'a str,
    pub data: &'a str,
    pub thread_id: Option<&'a str>,
    pub mentions: &'a [ReplyMention],
}

impl ReplyRequest<'_> {
    pub fn capacity_hint(&self) -> usize {
        let text_len = self.room.len() + self.data.len();
        if text_len <= 24
            && self.client_request_id.is_none()
            && self.thread_id.is_none()
            && self.mentions.is_empty()
            && !self
                .room
                .bytes()
                .chain(self.data.bytes())
                .any(|byte| matches!(byte, 0..=31 | b'"' | b'\\'))
        {
            return 64;
        }

        let capacity = 80
            + text_len
            + self.client_request_id.map_or(0, str::len)
            + self.thread_id.map_or(0, str::len)
            + 40 * self.mentions.len();
        if capacity < 1024 {
            capacity.next_power_of_two()
        } else {
            capacity
        }
    }

    pub fn write_json(&self, out: &mut Vec<u8>) -> serde_json::Result<()> {
        fn field<T: Serialize + ?Sized>(
            out: &mut Vec<u8>,
            prefix: &'static [u8],
            value: &T,
        ) -> serde_json::Result<()> {
            out.extend_from_slice(prefix);
            serde_json::to_writer(out, value)
        }

        out.push(b'{');
        if let Some(id) = self.client_request_id {
            field(out, br#""clientRequestId":"#, id)?;
            out.push(b',');
        }
        field(out, br#""type":"#, self.kind)?;
        field(out, br#","room":"#, self.room)?;
        field(out, br#","data":"#, self.data)?;
        if let Some(thread) = self.thread_id {
            field(out, br#","threadId":"#, thread)?;
        }
        if !self.mentions.is_empty() {
            field(out, br#","mentions":"#, self.mentions)?;
        }
        out.push(b'}');
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct PartSpec<'a> {
    pub index: usize,
    pub data: &'a Bytes,
    pub content_type: &'a str,
    pub file_name: Option<&'a str>,
}

impl Serialize for PartSpec<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut part =
            serializer.serialize_struct("PartSpec", 4 + usize::from(self.file_name.is_some()))?;
        part.serialize_field("index", &self.index)?;
        part.serialize_field("sha256Hex", sha256_hex_into(self.data, &mut [0; 64]))?;
        part.serialize_field("byteLength", &self.data.len())?;
        part.serialize_field("contentType", self.content_type)?;
        if let Some(name) = self.file_name {
            part.serialize_field("fileName", name)?;
        }
        part.end()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<&'a str>,
    #[serde(rename = "type")]
    pub kind: &'a str,
    pub room: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<&'a [PartSpec<'a>]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<[PartSpec<'a>; 1]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReplyAcceptedResponse {
    pub success: bool,
    #[serde(default, deserialize_with = "nullable")]
    pub delivery: String,
    pub request_id: String,
    #[serde(default, deserialize_with = "nullable")]
    pub room: String,
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct ReplyStatusSnapshot {
    #[serde(deserialize_with = "nullable")]
    pub request_id: String,
    #[serde(deserialize_with = "nullable")]
    pub state: ReplyState,
    #[serde(deserialize_with = "nullable")]
    pub updated_at_epoch_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ReplyStatusSnapshot {
    pub fn is_reissuable(&self) -> bool {
        self.state == ReplyState::Failed && self.reason.is_none()
    }
}
