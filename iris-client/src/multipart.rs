#[cfg(test)]
mod tests;

use std::fmt::NumBuffer;
use std::io::{self, Write};
use std::sync::Arc;

use aws_lc_rs::digest::{Context, SHA256};
use bytes::Bytes;

use crate::error::Error;
use crate::hmac::digest_hex;
use crate::mime::MediaContentType;
use crate::types::{MediaMetadata, PartSpec, ReplyFile};

pub const MAX_IMAGES_PER_REQUEST: usize = 8;
pub const MAX_MULTIPART_BODY_BYTES: usize = 31 * 1024 * 1024;
pub const MAX_METADATA_BYTES: usize = 64 * 1024;
pub const MAX_SINGLE_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_TOTAL_IMAGE_BYTES: usize = 30 * 1024 * 1024;
pub const MAX_SINGLE_FILE_BYTES: usize = 30 * 1024 * 1024;
const MAX_FILE_NAME_BYTES: usize = 255;
pub const MAX_FILE_MIME_BYTES: usize = 127;

#[derive(Debug)]
pub struct Envelope {
    pub content_type: String,
    pub body_sha256: [u8; 64],
    pub body: MultipartBody,
    pub length: u64,
}

#[derive(Debug)]
struct Part {
    header_len: usize,
    data: Bytes,
}

#[derive(Clone, Debug)]
pub struct MultipartBody {
    headers: Bytes,
    parts: Arc<[Part]>,
    index: usize,
}

impl Iterator for MultipartBody {
    type Item = Bytes;

    #[inline]
    fn next(&mut self) -> Option<Bytes> {
        let Some(part) = self.parts.get(self.index / 2) else {
            return (!self.headers.is_empty()).then(|| std::mem::take(&mut self.headers));
        };
        self.index += 1;
        Some(if self.index.is_multiple_of(2) {
            part.data.clone()
        } else {
            self.headers.split_to(part.header_len)
        })
    }
}

pub fn validate_images(images: &[Bytes]) -> Result<(), Error> {
    if images.is_empty() {
        return Err(Error::invalid_input("iris: at least one image is required"));
    }
    if images.len() > MAX_IMAGES_PER_REQUEST {
        return Err(Error::invalid_input(format!(
            "iris: too many images ({}, max {MAX_IMAGES_PER_REQUEST})",
            images.len()
        )));
    }
    let mut total = 0_usize;
    for (index, image) in images.iter().enumerate() {
        if image.is_empty() {
            return Err(Error::invalid_input(format!(
                "iris: image {index} is empty"
            )));
        }
        if image.len() > MAX_SINGLE_IMAGE_BYTES {
            return Err(Error::invalid_input(format!(
                "iris: image {index} too large ({} bytes, max {MAX_SINGLE_IMAGE_BYTES})",
                image.len()
            )));
        }
        total += image.len();
        if total > MAX_TOTAL_IMAGE_BYTES {
            return Err(Error::invalid_input(format!(
                "iris: image payloads too large ({total} bytes, max {MAX_TOTAL_IMAGE_BYTES})"
            )));
        }
    }
    Ok(())
}

fn validate_size(name: &str, length: u64, limit: usize) -> Result<(), Error> {
    if length > limit as u64 {
        return Err(Error::invalid_input(format!(
            "iris: {name} too large ({length} bytes, max {limit})"
        ))
        .context("validate multipart envelope"));
    }
    Ok(())
}

pub struct Metadata {
    headers: Vec<u8>,
    boundary_end: usize,
    length: u64,
}

impl Write for Metadata {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.length += bytes.len() as u64;
        if self.length <= MAX_METADATA_BYTES as u64 {
            self.headers.extend_from_slice(bytes);
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.headers.flush()
    }
}

impl Metadata {
    const DISPOSITION: &[u8] = b"\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n";

    fn new(boundary_len: usize, count: usize, text_len: usize) -> Self {
        const ENVELOPE_HINT: usize = 128;
        const PART_HINT: usize = 160;
        const PART_HEADER_HINT: usize = 128;
        let framing = (count + 2) * boundary_len + (count + 1) * PART_HEADER_HINT;
        let mut metadata = ENVELOPE_HINT + PART_HINT * count;
        if text_len > ENVELOPE_HINT && text_len + metadata <= MAX_METADATA_BYTES {
            metadata += text_len;
        }
        let mut headers = Vec::with_capacity(metadata + framing);
        headers.extend_from_slice(b"--");
        let boundary_end = headers.len() + boundary_len;
        headers.resize(boundary_end, 0);
        headers.extend_from_slice(Self::DISPOSITION);
        Self {
            headers,
            boundary_end,
            length: 0,
        }
    }

    pub fn encode(boundary_len: usize, metadata: &MediaMetadata<'_>) -> serde_json::Result<Self> {
        const INLINE_TEXT_LIMIT: usize = MAX_METADATA_BYTES / 8;
        let text_len = metadata.room.len() + metadata.thread_id.map_or(0, str::len);
        let mut encoded = Self::new(
            boundary_len,
            metadata.images.map_or(1, <[_]>::len),
            text_len,
        );
        if text_len > INLINE_TEXT_LIMIT {
            return encoded.encode_large(metadata);
        }
        serde_json::to_writer(&mut encoded.headers, metadata)?;
        encoded.length =
            (encoded.headers.len() - encoded.boundary_end - Self::DISPOSITION.len()) as u64;
        Ok(encoded)
    }

    #[cold]
    fn encode_large(mut self, metadata: &MediaMetadata<'_>) -> serde_json::Result<Self> {
        serde_json::to_writer(&mut self, metadata)?;
        Ok(self)
    }

    fn into_headers(mut self, boundary: &str) -> Result<Vec<u8>, Error> {
        validate_size("metadata", self.length, MAX_METADATA_BYTES)?;
        self.headers[2..self.boundary_end].copy_from_slice(boundary.as_bytes());
        Ok(self.headers)
    }
}

fn finish(boundary: &str, mut headers: Vec<u8>, parts: Arc<[Part]>) -> Result<Envelope, Error> {
    headers.extend_from_slice(b"\r\n--");
    headers.extend_from_slice(boundary.as_bytes());
    headers.extend_from_slice(b"--\r\n");
    let length = (headers.len() + parts.iter().map(|part| part.data.len()).sum::<usize>()) as u64;
    validate_size("multipart body", length, MAX_MULTIPART_BODY_BYTES)?;
    let mut digest = Context::new(&SHA256);
    let mut rest = headers.as_slice();
    for part in parts.iter() {
        let (header, next) = rest.split_at(part.header_len);
        digest.update(header);
        digest.update(&part.data);
        rest = next;
    }
    digest.update(rest);
    Ok(Envelope {
        content_type: ["multipart/form-data; boundary=", boundary].concat(),
        body_sha256: digest_hex(&digest.finish()),
        body: MultipartBody {
            headers: Bytes::from(headers),
            parts,
            index: 0,
        },
        length,
    })
}

pub fn image_envelope(
    boundary: &str,
    metadata: Metadata,
    parts: &[PartSpec<'_>],
) -> Result<Envelope, Error> {
    let mut headers = metadata.into_headers(boundary)?;
    let mut start = 0;
    let images: Arc<[Part]> = parts
        .iter()
        .map(|part| {
            headers.extend_from_slice(b"\r\n--");
            headers.extend_from_slice(boundary.as_bytes());
            headers.extend_from_slice(
                b"\r\nContent-Disposition: form-data; name=\"image\"; filename=\"image-",
            );
            headers.extend_from_slice(part.index.format_into(&mut NumBuffer::new()).as_bytes());
            headers.extend_from_slice(b"\"\r\nContent-Type: ");
            headers.extend_from_slice(part.content_type.as_bytes());
            headers.extend_from_slice(b"\r\n\r\n");
            let header_len = headers.len() - start;
            start = headers.len();
            Part {
                header_len,
                data: part.data.clone(),
            }
        })
        .collect();
    finish(boundary, headers, images)
}

pub fn file_envelope(
    boundary: &str,
    metadata: Metadata,
    file: &ReplyFile,
) -> Result<Envelope, Error> {
    let mut headers = metadata.into_headers(boundary)?;
    let content_type = file.content_type().as_str();
    let file_name = file.file_name();
    write!(
        headers,
        "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: {content_type}\r\n\r\n"
    )
    .expect("write multipart file header");
    let part = Part {
        header_len: headers.len(),
        data: file.data().clone(),
    };
    finish(boundary, headers, Arc::new([part]))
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
        return Err(Error::invalid_input("iris: invalid file name"));
    }
    Ok(())
}

pub fn normalize_file_content_type(content_type: &str) -> Result<MediaContentType, Error> {
    let parsed = MediaContentType::parse(content_type)?;
    if parsed.as_str().len() > MAX_FILE_MIME_BYTES {
        return Err(Error::invalid_input(format!(
            "iris: invalid file content type {content_type:?}"
        )));
    }
    Ok(parsed)
}
