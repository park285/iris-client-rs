#[cfg(test)]
mod tests;

use std::borrow::Cow;

use bytes::Bytes;
use http::HeaderMap;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use serde::Deserialize;

use crate::error::Error;
use crate::mime;
use crate::types::{MediaChunkRequest, MediaChunkResponse};

pub const PATH_MEDIA_CHUNK: &str = "/media/chunk";

const MEDIA_MAX_INDEX: i64 = 9;
const MEDIA_MAX_COUNT: i64 = MEDIA_MAX_INDEX + 1;
const MEDIA_MAX_CHUNK_BYTES: i64 = 512 * 1024;
const MEDIA_MAX_TOTAL_BYTES: i64 = 30 * 1024 * 1024;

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

fn lower_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_metadata(response: &MediaChunkResponse, media_index: i64) -> Result<(), Error> {
    if !(1..=MEDIA_MAX_TOTAL_BYTES).contains(&response.total_length) {
        return Err(Error::invalid_input(format!(
            "totalLength must be between 1 and {MEDIA_MAX_TOTAL_BYTES}, got {}",
            response.total_length
        )));
    }
    if !(1..=MEDIA_MAX_COUNT).contains(&response.media_count) {
        return Err(Error::invalid_input(format!(
            "mediaCount must be between 1 and {MEDIA_MAX_COUNT}, got {}",
            response.media_count
        )));
    }
    if media_index < 0 || media_index >= response.media_count {
        return Err(Error::invalid_input(format!(
            "mediaIndex {media_index} is outside mediaCount {}",
            response.media_count
        )));
    }
    if response.mime_type.trim() != response.mime_type || !mime::valid_mime(&response.mime_type) {
        return Err(Error::invalid_input("mimeType is invalid"));
    }
    if !lower_sha256_hex(&response.sha256) {
        return Err(Error::invalid_input(
            "sha256 must be lowercase 64-hex SHA-256",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChunkMetadata {
    total_length: i64,
    mime_type: String,
    sha256: String,
    eof: bool,
    media_count: i64,
}

fn check_content_length(headers: &HeaderMap, actual: usize) -> Result<(), Error> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let Some(length) = values.next() else {
        return Ok(());
    };
    if values.next().is_some()
        || !length.as_bytes().iter().all(u8::is_ascii_digit)
        || length.to_str().ok().and_then(|s| s.parse::<usize>().ok()) != Some(actual)
    {
        return Err(Error::invalid_input("invalid media Content-Length"));
    }
    Ok(())
}

pub fn decode_response(headers: &HeaderMap, chunk: Bytes) -> Result<MediaChunkResponse, Error> {
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    let mut metadata = headers.get_all("x-iris-media").iter();
    let Some(value) = metadata.next() else {
        return Err(Error::invalid_input("missing media metadata"));
    };
    if !types.next().is_some_and(|value| {
        value
            .as_bytes()
            .eq_ignore_ascii_case(b"application/octet-stream")
    }) || types.next().is_some()
        || headers.contains_key(CONTENT_ENCODING)
        || metadata.next().is_some()
        || value.len() > 1024
    {
        return Err(Error::invalid_input("invalid media response headers"));
    }
    check_content_length(headers, chunk.len())?;
    let meta: ChunkMetadata = crate::json::decode(value.as_bytes())?;
    Ok(MediaChunkResponse {
        chunk,
        total_length: meta.total_length,
        mime_type: meta.mime_type,
        sha256: meta.sha256,
        eof: meta.eof,
        media_count: meta.media_count,
    })
}

fn validate_range(
    response: &MediaChunkResponse,
    request: &MediaChunkRequest,
    length: i64,
) -> Result<(), Error> {
    if request.offset() < 0 || request.offset() > i64::MAX - length {
        return Err(Error::invalid_input("media chunk range overflows int64"));
    }
    let end = request.offset() + length;
    if end > response.total_length {
        return Err(Error::invalid_input(format!(
            "media chunk ends at {end} beyond totalLength {}",
            response.total_length
        )));
    }
    if response.eof != (end == response.total_length) {
        return Err(Error::invalid_input("eof does not match media chunk end"));
    }
    if !response.eof && length != request.length() {
        return Err(Error::invalid_input(format!(
            "non-final chunk length must equal requested length {}, got {length}",
            request.length()
        )));
    }
    Ok(())
}

pub fn validate_response(
    response: &MediaChunkResponse,
    request: &MediaChunkRequest,
) -> Result<(), Error> {
    validate_metadata(response, request.media_index())
        .map_err(|error| error.context("validate metadata"))?;
    let length = i64::try_from(response.chunk.len()).unwrap_or(i64::MAX);
    if !(1..=request.length()).contains(&length) {
        return Err(Error::invalid_input(format!(
            "chunk length must be between 1 and {}, got {length}",
            request.length()
        )));
    }
    validate_range(response, request, length)
}
