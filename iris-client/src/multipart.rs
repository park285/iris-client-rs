#[cfg(test)]
mod tests;

use aws_lc_rs::digest::{Context, SHA256};
use bytes::Bytes;

use crate::error::Error;
use crate::hmac::hex;

pub const MAX_IMAGES_PER_REQUEST: usize = 8;
pub const MAX_MULTIPART_BODY_BYTES: usize = 31 * 1024 * 1024;
pub const MAX_METADATA_BYTES: usize = 64 * 1024;
pub const MAX_SINGLE_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_TOTAL_IMAGE_BYTES: usize = 30 * 1024 * 1024;
pub const MAX_SINGLE_FILE_BYTES: usize = 30 * 1024 * 1024;
const MAX_FILE_NAME_BYTES: usize = 255;
const MAX_FILE_MIME_BYTES: usize = 127;

pub struct Envelope {
    pub content_type: String,
    pub body_sha256: String,
    pub chunks: Vec<Bytes>,
}

pub fn validate_images(images: &[Bytes]) -> Result<(), Error> {
    if images.is_empty() {
        return Err(Error::message("iris: at least one image is required"));
    }
    if images.len() > MAX_IMAGES_PER_REQUEST {
        return Err(Error::message(format!(
            "iris: too many images ({}, max {MAX_IMAGES_PER_REQUEST})",
            images.len()
        )));
    }
    let mut total = 0_usize;
    for (index, image) in images.iter().enumerate() {
        if image.is_empty() {
            return Err(Error::message(format!("iris: image {index} is empty")));
        }
        if image.len() > MAX_SINGLE_IMAGE_BYTES {
            return Err(Error::message(format!(
                "iris: image {index} too large ({} bytes, max {MAX_SINGLE_IMAGE_BYTES})",
                image.len()
            )));
        }
        total += image.len();
        if total > MAX_TOTAL_IMAGE_BYTES {
            return Err(Error::message(format!(
                "iris: image payloads too large ({total} bytes, max {MAX_TOTAL_IMAGE_BYTES})"
            )));
        }
    }
    Ok(())
}

fn validate_envelope(metadata_length: usize, body_length: usize) -> Result<(), Error> {
    if metadata_length > MAX_METADATA_BYTES {
        return Err(Error::message(format!(
            "iris: metadata too large ({metadata_length} bytes, max {MAX_METADATA_BYTES})"
        )));
    }
    if body_length > MAX_MULTIPART_BODY_BYTES {
        return Err(Error::message(format!(
            "iris: multipart body too large ({body_length} bytes, max {MAX_MULTIPART_BODY_BYTES})"
        )));
    }
    Ok(())
}

fn finish(boundary: &str, metadata_length: usize, chunks: Vec<Bytes>) -> Result<Envelope, Error> {
    let length = chunks.iter().map(Bytes::len).sum();
    validate_envelope(metadata_length, length)
        .map_err(|error| error.context("validate multipart envelope"))?;
    let mut digest = Context::new(&SHA256);
    for chunk in &chunks {
        digest.update(chunk);
    }
    Ok(Envelope {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        body_sha256: hex(digest.finish().as_ref()),
        chunks,
    })
}

pub fn image_envelope(
    boundary: &str,
    metadata: Bytes,
    images: &[Bytes],
    content_types: &[&str],
) -> Result<Envelope, Error> {
    let metadata_length = metadata.len();
    let mut chunks = vec![
        Bytes::from(format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n"
        )),
        metadata,
        Bytes::from_static(b"\r\n"),
    ];
    for (index, (image, content_type)) in images.iter().zip(content_types).enumerate() {
        chunks.push(Bytes::from(format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; filename=\"image-{index}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )));
        chunks.push(image.clone());
        chunks.push(Bytes::from_static(b"\r\n"));
    }
    chunks.push(Bytes::from(format!("--{boundary}--\r\n")));
    finish(boundary, metadata_length, chunks)
}

pub fn file_envelope(
    boundary: &str,
    metadata: &[u8],
    file: &crate::client::ReplyFile,
    content_type: &str,
) -> Result<Envelope, Error> {
    let mut prefix =
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n")
            .into_bytes();
    prefix.extend_from_slice(metadata);
    prefix.extend_from_slice(
        format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {content_type}\r\n\r\n",
            file.file_name()
        )
        .as_bytes(),
    );
    let chunks = vec![
        Bytes::from(prefix),
        file.data().clone(),
        Bytes::from(format!("\r\n--{boundary}--\r\n")),
    ];
    finish(boundary, metadata.len(), chunks)
}

pub fn validate_file_name(file_name: &str) -> Result<(), Error> {
    let invalid = file_name.is_empty()
        || file_name == "."
        || file_name == ".."
        || file_name.len() > MAX_FILE_NAME_BYTES
        || file_name
            .chars()
            .any(|character| character.is_control() || "/\\\";".contains(character));
    if invalid {
        return Err(Error::message("iris: invalid file name"));
    }
    Ok(())
}

const fn mime_token_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase()
        || byte.is_ascii_digit()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

pub fn normalize_file_content_type(content_type: &str) -> Result<String, Error> {
    let normalized = content_type.trim().to_lowercase();
    let invalid = || Error::message(format!("iris: invalid file content type {content_type:?}"));
    if normalized.is_empty() || normalized.len() > MAX_FILE_MIME_BYTES || normalized.contains(';') {
        return Err(invalid());
    }
    let (top, subtype) = normalized.split_once('/').ok_or_else(invalid)?;
    let token = |value: &str| !value.is_empty() && value.bytes().all(mime_token_byte);
    if !token(top) || !token(subtype) {
        return Err(invalid());
    }
    Ok(normalized)
}

pub fn normalize_reply_file(file: &crate::client::ReplyFile) -> Result<String, Error> {
    if file.data().is_empty() {
        return Err(Error::message("iris: file payload is empty"));
    }
    if file.data().len() > MAX_SINGLE_FILE_BYTES {
        return Err(Error::message(format!(
            "iris: file payload exceeds {MAX_SINGLE_FILE_BYTES} bytes"
        )));
    }
    validate_file_name(file.file_name()).map_err(|error| error.context("validate file name"))?;
    normalize_file_content_type(file.content_type())
        .map_err(|error| error.context("normalize content type"))
}
