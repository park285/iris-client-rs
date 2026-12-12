#[cfg(test)]
mod tests;

use base64ct::{Base64, Encoding};

use crate::error::Error;
use crate::mime::MediaContentType;
use crate::types::{MediaChunkRequest, MediaChunkResponse, MediaKind};

pub const PATH_MEDIA_CHUNK: &str = "/media/chunk";

const MEDIA_MAX_INDEX: i64 = 9;
const MEDIA_MAX_COUNT: i64 = MEDIA_MAX_INDEX + 1;
const MEDIA_MAX_CHUNK_BYTES: i64 = 512 * 1024;
const MEDIA_MAX_TOTAL_BYTES: i64 = 30 * 1024 * 1024;

pub struct MediaRequestFields<'a> {
    pub message_id: &'a str,
    pub source_generation_id: i64,
    pub raw_source_log_id: i64,
    pub source_log_id: i64,
    pub chat_id: &'a str,
    pub chat_log_id: &'a str,
    pub kind: MediaKind,
    pub media_index: i64,
    pub offset: i64,
    pub length: i64,
}

fn positive_decimal(label: &str, value: &str) -> Result<String, Error> {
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
    Ok(value.to_owned())
}

fn positive(label: &str, value: i64) -> Result<(), Error> {
    if value <= 0 {
        return Err(Error::invalid_input(format!(
            "{label} must be positive, got {value}"
        )));
    }
    Ok(())
}

pub fn build_validated(fields: &MediaRequestFields<'_>) -> Result<MediaChunkRequest, Error> {
    let message_id = fields.message_id.trim();
    if message_id.is_empty() {
        return Err(Error::invalid_input("messageId must not be blank"));
    }
    if fields.source_generation_id < 0 {
        return Err(Error::invalid_input(format!(
            "sourceGenerationId must be non-negative, got {}",
            fields.source_generation_id
        )));
    }
    positive("rawSourceLogId", fields.raw_source_log_id)?;
    positive("sourceLogId", fields.source_log_id)?;
    let chat_id = positive_decimal("chatId", fields.chat_id)?;
    let chat_log_id = positive_decimal("chatLogId", fields.chat_log_id)?;
    check_range(fields.media_index, fields.offset, fields.length)?;
    Ok(MediaChunkRequest {
        message_id: message_id.to_owned(),
        source_generation_id: fields.source_generation_id,
        raw_source_log_id: fields.raw_source_log_id,
        source_log_id: fields.source_log_id,
        chat_id,
        chat_log_id,
        kind: fields.kind,
        media_index: fields.media_index,
        offset: fields.offset,
        length: fields.length,
    })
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

pub fn normalize_request(request: &MediaChunkRequest) -> Result<MediaChunkRequest, Error> {
    build_validated(&MediaRequestFields {
        message_id: request.message_id(),
        source_generation_id: request.source_generation_id(),
        raw_source_log_id: request.raw_source_log_id(),
        source_log_id: request.source_log_id(),
        chat_id: request.chat_id(),
        chat_log_id: request.chat_log_id(),
        kind: request.kind(),
        media_index: request.media_index(),
        offset: request.offset(),
        length: request.length(),
    })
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
    if response.mime_type.trim() != response.mime_type
        || MediaContentType::parse(&response.mime_type).is_err()
    {
        return Err(Error::invalid_input("mimeType is invalid"));
    }
    if !lower_sha256_hex(&response.sha256) {
        return Err(Error::invalid_input(
            "sha256 must be lowercase 64-hex SHA-256",
        ));
    }
    Ok(())
}

pub fn decode_chunk(chunk: &str, requested: i64) -> Result<Vec<u8>, Error> {
    let max_encoded = (requested + 2) / 3 * 4;
    if i64::try_from(chunk.len()).unwrap_or(i64::MAX) > max_encoded {
        return Err(Error::invalid_input("chunkBase64 exceeds requested length"));
    }
    let decoded = Base64::decode_vec(chunk)
        .map_err(|_| Error::invalid_input("chunkBase64 must be canonical base64"))?;
    let length = i64::try_from(decoded.len()).unwrap_or(i64::MAX);
    if length < 1 || length > requested {
        return Err(Error::invalid_input(format!(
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
    let decoded = decode_chunk(&response.chunk_base64, request.length())
        .map_err(|error| error.context("decode chunk"))?;
    validate_range(
        response,
        request,
        i64::try_from(decoded.len()).unwrap_or(i64::MAX),
    )
}
