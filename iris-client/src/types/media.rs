use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::media;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum MediaKind {
    #[serde(rename = "2")]
    Image,
    #[serde(rename = "27")]
    MultiImage,
    #[serde(rename = "18")]
    File,
}

impl MediaKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "2",
            Self::MultiImage => "27",
            Self::File => "18",
        }
    }
}

impl fmt::Display for MediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<&str> for MediaKind {
    type Error = Error;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "2" => Ok(Self::Image),
            "27" => Ok(Self::MultiImage),
            "18" => Ok(Self::File),
            _ => Err(Error::invalid_input(
                "type must be one of \"2\", \"27\", or \"18\"",
            )),
        }
    }
}

impl FromStr for MediaKind {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct MediaChunkRequest {
    pub(crate) message_id: String,
    pub(crate) source_generation_id: i64,
    pub(crate) raw_source_log_id: i64,
    pub(crate) source_log_id: i64,
    pub(crate) chat_id: String,
    pub(crate) chat_log_id: String,
    #[serde(rename = "type")]
    pub(crate) kind: MediaKind,
    pub(crate) media_index: i64,
    pub(crate) offset: i64,
    pub(crate) length: i64,
}

impl MediaChunkRequest {
    pub const fn builder() -> MediaChunkRequestBuilder {
        MediaChunkRequestBuilder {
            message_id: String::new(),
            source_generation_id: 0,
            raw_source_log_id: 0,
            source_log_id: 0,
            chat_id: String::new(),
            chat_log_id: String::new(),
            kind: None,
            media_index: 0,
            offset: 0,
            length: 0,
        }
    }

    pub fn message_id(&self) -> &str {
        &self.message_id
    }

    pub const fn source_generation_id(&self) -> i64 {
        self.source_generation_id
    }

    pub const fn raw_source_log_id(&self) -> i64 {
        self.raw_source_log_id
    }

    pub const fn source_log_id(&self) -> i64 {
        self.source_log_id
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub fn chat_log_id(&self) -> &str {
        &self.chat_log_id
    }

    pub const fn kind(&self) -> MediaKind {
        self.kind
    }

    pub const fn media_index(&self) -> i64 {
        self.media_index
    }

    pub const fn offset(&self) -> i64 {
        self.offset
    }

    pub const fn length(&self) -> i64 {
        self.length
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MediaChunkRequestBuilder {
    message_id: String,
    source_generation_id: i64,
    raw_source_log_id: i64,
    source_log_id: i64,
    chat_id: String,
    chat_log_id: String,
    kind: Option<MediaKind>,
    media_index: i64,
    offset: i64,
    length: i64,
}

impl MediaChunkRequestBuilder {
    #[must_use]
    pub fn message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = message_id.into();
        self
    }

    #[must_use]
    pub const fn source_generation_id(mut self, source_generation_id: i64) -> Self {
        self.source_generation_id = source_generation_id;
        self
    }

    #[must_use]
    pub const fn raw_source_log_id(mut self, raw_source_log_id: i64) -> Self {
        self.raw_source_log_id = raw_source_log_id;
        self
    }

    #[must_use]
    pub const fn source_log_id(mut self, source_log_id: i64) -> Self {
        self.source_log_id = source_log_id;
        self
    }

    #[must_use]
    pub fn chat_id(mut self, chat_id: impl Into<String>) -> Self {
        self.chat_id = chat_id.into();
        self
    }

    #[must_use]
    pub fn chat_log_id(mut self, chat_log_id: impl Into<String>) -> Self {
        self.chat_log_id = chat_log_id.into();
        self
    }

    #[must_use]
    pub const fn kind(mut self, kind: MediaKind) -> Self {
        self.kind = Some(kind);
        self
    }

    #[must_use]
    pub const fn media_index(mut self, media_index: i64) -> Self {
        self.media_index = media_index;
        self
    }

    #[must_use]
    pub const fn offset(mut self, offset: i64) -> Self {
        self.offset = offset;
        self
    }

    #[must_use]
    pub const fn length(mut self, length: i64) -> Self {
        self.length = length;
        self
    }

    pub fn build(self) -> Result<MediaChunkRequest, Error> {
        let kind = self
            .kind
            .ok_or_else(|| Error::invalid_input("type is required"))?;
        media::normalize_request(Cow::Owned(MediaChunkRequest {
            message_id: self.message_id,
            source_generation_id: self.source_generation_id,
            raw_source_log_id: self.raw_source_log_id,
            source_log_id: self.source_log_id,
            chat_id: self.chat_id,
            chat_log_id: self.chat_log_id,
            kind,
            media_index: self.media_index,
            offset: self.offset,
            length: self.length,
        }))
        .map(Cow::into_owned)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct MediaChunkResponse {
    pub chunk_base64: String,
    pub total_length: i64,
    pub mime_type: String,
    pub sha256: String,
    pub eof: bool,
    pub media_count: i64,
}
