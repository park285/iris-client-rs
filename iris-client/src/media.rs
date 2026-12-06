#[cfg(test)]
mod tests;

use base64ct::{Base64, Encoding};

use crate::error::Error;
use crate::types::{MediaChunkRequest, MediaChunkResponse};

pub const PATH_MEDIA_CHUNK: &str = "/media/chunk";

const MEDIA_TYPE_IMAGE: &str = "2";
const MEDIA_TYPE_MULTI_IMAGE: &str = "27";
const MEDIA_TYPE_FILE: &str = "18";
const MEDIA_MAX_INDEX: i64 = 9;
const MEDIA_MAX_COUNT: i64 = MEDIA_MAX_INDEX + 1;
const MEDIA_MAX_CHUNK_BYTES: i64 = 512 * 1024;
const MEDIA_MAX_TOTAL_BYTES: i64 = 30 * 1024 * 1024;
const MEDIA_MAX_MIME_BYTES: usize = 128;

fn positive_decimal(label: &str, value: &str) -> Result<String, Error> {
    if value.trim().is_empty() {
        return Err(Error::message(format!("{label} must not be blank")));
    }
    let canonical = !value.starts_with('0')
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.parse::<i64>().is_ok_and(|parsed| parsed > 0);
    if !canonical {
        return Err(Error::message(format!(
            "{label} must be a canonical positive decimal"
        )));
    }
    Ok(value.to_owned())
}

fn positive(label: &str, value: i64) -> Result<(), Error> {
    if value <= 0 {
        return Err(Error::message(format!(
            "{label} must be positive, got {value}"
        )));
    }
    Ok(())
}

fn identity(request: &MediaChunkRequest) -> Result<MediaChunkRequest, Error> {
    let message_id = request.message_id.trim();
    if message_id.is_empty() {
        return Err(Error::message("messageId must not be blank"));
    }
    if request.source_generation_id < 0 {
        return Err(Error::message(format!(
            "sourceGenerationId must be non-negative, got {}",
            request.source_generation_id
        )));
    }
    positive("rawSourceLogId", request.raw_source_log_id)?;
    positive("sourceLogId", request.source_log_id)?;
    Ok(MediaChunkRequest {
        message_id: message_id.to_owned(),
        chat_id: positive_decimal("chatId", &request.chat_id)?,
        chat_log_id: positive_decimal("chatLogId", &request.chat_log_id)?,
        ..request.clone()
    })
}

pub fn normalize_request(request: &MediaChunkRequest) -> Result<MediaChunkRequest, Error> {
    let normalized = identity(request)?;
    if ![MEDIA_TYPE_IMAGE, MEDIA_TYPE_MULTI_IMAGE, MEDIA_TYPE_FILE]
        .contains(&normalized.kind.as_str())
    {
        return Err(Error::message(format!(
            "type must be one of {MEDIA_TYPE_IMAGE:?}, {MEDIA_TYPE_MULTI_IMAGE:?}, or {MEDIA_TYPE_FILE:?}"
        )));
    }
    if !(0..=MEDIA_MAX_INDEX).contains(&normalized.media_index) {
        return Err(Error::message(format!(
            "mediaIndex must be between 0 and {MEDIA_MAX_INDEX}, got {}",
            normalized.media_index
        )));
    }
    if normalized.offset < 0 {
        return Err(Error::message(format!(
            "offset must be non-negative, got {}",
            normalized.offset
        )));
    }
    if !(1..=MEDIA_MAX_CHUNK_BYTES).contains(&normalized.length) {
        return Err(Error::message(format!(
            "length must be between 1 and {MEDIA_MAX_CHUNK_BYTES}, got {}",
            normalized.length
        )));
    }
    if normalized.offset > i64::MAX - normalized.length {
        return Err(Error::message(format!(
            "offset plus length overflows int64: offset={} length={}",
            normalized.offset, normalized.length
        )));
    }
    Ok(normalized)
}

fn mime_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                )
        })
}

fn valid_mime_type(value: &str) -> bool {
    value.len() <= MEDIA_MAX_MIME_BYTES
        && value.is_ascii()
        && value
            .split_once('/')
            .is_some_and(|(major, minor)| mime_token(major) && mime_token(minor))
}

fn lower_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_metadata(response: &MediaChunkResponse, media_index: i64) -> Result<(), Error> {
    if !(1..=MEDIA_MAX_TOTAL_BYTES).contains(&response.total_length) {
        return Err(Error::message(format!(
            "totalLength must be between 1 and {MEDIA_MAX_TOTAL_BYTES}, got {}",
            response.total_length
        )));
    }
    if !(1..=MEDIA_MAX_COUNT).contains(&response.media_count) {
        return Err(Error::message(format!(
            "mediaCount must be between 1 and {MEDIA_MAX_COUNT}, got {}",
            response.media_count
        )));
    }
    if media_index < 0 || media_index >= response.media_count {
        return Err(Error::message(format!(
            "mediaIndex {media_index} is outside mediaCount {}",
            response.media_count
        )));
    }
    if !valid_mime_type(&response.mime_type) {
        return Err(Error::message("mimeType is invalid"));
    }
    if !lower_sha256_hex(&response.sha256) {
        return Err(Error::message("sha256 must be lowercase 64-hex SHA-256"));
    }
    Ok(())
}

pub fn decode_chunk(chunk: &str, requested: i64) -> Result<Vec<u8>, Error> {
    let max_encoded = (requested + 2) / 3 * 4;
    if i64::try_from(chunk.len()).unwrap_or(i64::MAX) > max_encoded {
        return Err(Error::message("chunkBase64 exceeds requested length"));
    }
    let decoded = Base64::decode_vec(chunk)
        .map_err(|_| Error::message("chunkBase64 must be canonical base64"))?;
    let length = i64::try_from(decoded.len()).unwrap_or(i64::MAX);
    if length < 1 || length > requested {
        return Err(Error::message(format!(
            "decoded chunk length must be between 1 and {requested}, got {length}"
        )));
    }
    Ok(decoded)
}

fn validate_range(
    response: &MediaChunkResponse,
    request: &MediaChunkRequest,
    length: i64,
) -> Result<(), Error> {
    if request.offset < 0 || request.offset > i64::MAX - length {
        return Err(Error::message("media chunk range overflows int64"));
    }
    let end = request.offset + length;
    if end > response.total_length {
        return Err(Error::message(format!(
            "media chunk ends at {end} beyond totalLength {}",
            response.total_length
        )));
    }
    if response.eof != (end == response.total_length) {
        return Err(Error::message("eof does not match media chunk end"));
    }
    if !response.eof && length != request.length {
        return Err(Error::message(format!(
            "non-final chunk length must equal requested length {}, got {length}",
            request.length
        )));
    }
    Ok(())
}

pub fn validate_response(
    response: &MediaChunkResponse,
    request: &MediaChunkRequest,
) -> Result<(), Error> {
    validate_metadata(response, request.media_index)
        .map_err(|error| error.context("validate metadata"))?;
    let decoded = decode_chunk(&response.chunk_base64, request.length)
        .map_err(|error| error.context("decode chunk"))?;
    validate_range(
        response,
        request,
        i64::try_from(decoded.len()).unwrap_or(i64::MAX),
    )
}
