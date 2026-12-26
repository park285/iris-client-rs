use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use bytes::Bytes;
use serde::Serialize;

use crate::error::Error;

const MEDIA_MAX_INDEX: i64 = 9;
pub const MEDIA_MAX_COUNT: i64 = MEDIA_MAX_INDEX + 1;
const MEDIA_MAX_CHUNK_BYTES: i64 = 512 * 1024;
pub const MEDIA_MAX_TOTAL_BYTES: i64 = 30 * 1024 * 1024;

fn positive_decimal(label: &str, value: &str) -> Result<(), Error> {
    if value.trim().is_empty() {
        return Err(Error::invalid_input(format!("{label} must not be blank")));
    }
    let canonical = !value.starts_with('0')
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<i64>().is_ok_and(|parsed| parsed > 0);
    if !canonical {
        return Err(Error::invalid_input(format!(
            "{label} must be a canonical positive decimal"
        )));
    }
    Ok(())
}

fn positive(label: &str, value: i64) -> Result<(), Error> {
    if value <= 0 {
        return Err(Error::invalid_input(format!(
            "{label} must be positive, got {value}"
        )));
    }
    Ok(())
}

fn check_range(media_index: i64, offset: i64, length: i64) -> Result<(), Error> {
    if !(0..=MEDIA_MAX_INDEX).contains(&media_index) {
        return Err(Error::invalid_input(format!(
            "mediaIndex must be between 0 and {MEDIA_MAX_INDEX}, got {media_index}"
        )));
    }
    if offset < 0 {
        return Err(Error::invalid_input(format!(
            "offset must be non-negative, got {offset}"
        )));
    }
    if !(1..=MEDIA_MAX_CHUNK_BYTES).contains(&length) {
        return Err(Error::invalid_input(format!(
            "length must be between 1 and {MEDIA_MAX_CHUNK_BYTES}, got {length}"
        )));
    }
    if offset > i64::MAX - length {
        return Err(Error::invalid_input(format!(
            "offset plus length overflows int64: offset={offset} length={length}"
        )));
    }
    if offset >= MEDIA_MAX_TOTAL_BYTES {
        return Err(Error::invalid_input(format!(
            "offset must be less than {MEDIA_MAX_TOTAL_BYTES}, got {offset}"
        )));
    }
    Ok(())
}

pub fn normalize_request(
    mut request: Cow<'_, MediaChunkRequest>,
) -> Result<Cow<'_, MediaChunkRequest>, Error> {
    let message_id = request.message_id().trim();
    if message_id.is_empty() {
        return Err(Error::invalid_input("messageId must not be blank"));
    }
    if request.source_generation_id() < 0 {
        return Err(Error::invalid_input(format!(
            "sourceGenerationId must be non-negative, got {}",
            request.source_generation_id()
        )));
    }
    positive("rawSourceLogId", request.raw_source_log_id())?;
    positive("sourceLogId", request.source_log_id())?;
    positive_decimal("chatId", request.chat_id())?;
    positive_decimal("chatLogId", request.chat_log_id())?;
    check_range(request.media_index(), request.offset(), request.length())?;
    if message_id.len() != request.message_id().len() {
        let normalized = message_id.to_owned();
        request.to_mut().message_id = normalized;
    }
    Ok(request)
}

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
        normalize_request(Cow::Owned(MediaChunkRequest {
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MediaChunkResponse {
    pub chunk: Bytes,
    pub total_length: i64,
    pub mime_type: String,
    pub sha256: String,
    pub eof: bool,
    pub media_count: i64,
}
