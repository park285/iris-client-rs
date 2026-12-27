use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use bytes::Bytes;

use super::request::Call;
use super::{Client, MIME_IMAGE_PNG, PATH_REPLY};
use crate::ReplyReceipt;
use crate::error::Error;
use crate::hmac::hex_into;
use crate::mime::MediaContentType;
use crate::multipart;
use crate::types::{
    FileOptions, ImageOptions, MediaMetadata, PartSpec, ReplyFile, ReplyMention, ReplyMeta,
    ReplyPayload, ReplyRequest, TextOptions,
};

const ALLOWED_MEDIA_TYPES: [&str; 5] = [
    MIME_IMAGE_PNG,
    "image/jpeg",
    "image/webp",
    "image/gif",
    "video/mp4",
];

fn thread_id_value(thread_id: &str) -> Result<&str, Error> {
    let trimmed = thread_id.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input("iris: threadId must not be blank"));
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::invalid_input(format!(
            "iris: threadId must be numeric, got {thread_id:?}"
        )));
    }
    Ok(trimmed)
}

struct CheckedMeta<'a> {
    client_request_id: Option<&'a str>,
    thread_id: Option<&'a str>,
}

fn check_meta(meta: &ReplyMeta) -> Result<CheckedMeta<'_>, Error> {
    let client_request_id = meta.client_request_id.as_deref();
    let thread_id = meta.thread_id.as_deref().map(thread_id_value).transpose()?;
    Ok(CheckedMeta {
        client_request_id,
        thread_id,
    })
}

const fn is_mp4_brand(brand: [u8; 4]) -> bool {
    matches!(
        &brand,
        b"mp41" | b"mp42" | b"isom" | b"iso2" | b"M4V " | b"avc1"
    )
}

const fn detect_image_content_type(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some(MIME_IMAGE_PNG),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [_, _, _, _, b'f', b't', b'y', b'p', b0, b1, b2, b3, ..]
            if is_mp4_brand([*b0, *b1, *b2, *b3]) =>
        {
            Some("video/mp4")
        }
        _ => None,
    }
}

fn unrecognized_image(index: usize) -> Error {
    Error::invalid_input("iris: unrecognized image format").context(format!("image {index}"))
}

fn first_image_part<'a>(
    data: &'a Bytes,
    explicit: Option<&MediaContentType>,
) -> Result<PartSpec<'a>, Error> {
    let explicit = explicit.map(MediaContentType::as_str);
    if let Some(expected) = explicit
        && !ALLOWED_MEDIA_TYPES.contains(&expected)
    {
        return Err(Error::invalid_input(format!(
            "iris: unsupported image content type {expected:?}"
        )));
    }
    let content_type = detect_image_content_type(data).ok_or_else(|| unrecognized_image(0))?;
    if let Some(expected) = explicit
        && content_type != expected
    {
        return Err(Error::invalid_input(format!(
            "iris: imageContentType {expected:?} does not match detected image format {content_type:?}"
        )));
    }
    Ok(PartSpec {
        index: 0,
        data,
        content_type,
        file_name: None,
    })
}

const BOUNDARY_LEN: usize = 32;

fn boundary(buffer: &mut [u8; BOUNDARY_LEN]) -> Result<&str, Error> {
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("iris: secure random source failed"))?;
    Ok(hex_into(&random, buffer))
}

fn encode_metadata(metadata: &MediaMetadata<'_>) -> Result<multipart::Metadata, Error> {
    multipart::Metadata::encode(BOUNDARY_LEN, metadata)
        .map_err(|error| Error::caused(format!("post {PATH_REPLY}: encode metadata"), error))
}

impl Client {
    pub async fn send_reply(
        &self,
        room: &str,
        payload: ReplyPayload<'_>,
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        self.inner.check_open()?;
        let kind = payload.kind_str();
        match payload {
            ReplyPayload::Text { text, mentions } => self
                .send_text(kind, room, text, mentions, meta)
                .await
                .map_err(|error| error.context("send iris reply")),
            ReplyPayload::RichText { markdown, mentions } => self
                .send_text(kind, room, markdown, mentions, meta)
                .await
                .map_err(|error| error.context("send iris reply-richtext")),
            ReplyPayload::Image { data, content_type } => {
                self.send_single_image(room, data, content_type.as_ref(), meta)
                    .await
            }
            ReplyPayload::MultipleImages { images } => self
                .send_images(kind, room, images, None, meta)
                .await
                .map_err(|error| error.static_context("send iris multiple images")),
            ReplyPayload::File { file } => self
                .send_reply_file(kind, room, file, meta)
                .await
                .map_err(|error| error.context("send iris file")),
        }
    }

    pub async fn send_message(
        &self,
        room: &str,
        message: &str,
        options: &TextOptions,
    ) -> Result<ReplyReceipt, Error> {
        self.send_reply(
            room,
            ReplyPayload::text(message, &options.mentions),
            &options.meta,
        )
        .await
    }

    pub async fn send_rich_text(
        &self,
        room: &str,
        markdown: &str,
        options: &TextOptions,
    ) -> Result<ReplyReceipt, Error> {
        self.send_reply(
            room,
            ReplyPayload::rich_text(markdown, &options.mentions),
            &options.meta,
        )
        .await
    }

    pub async fn send_image(
        &self,
        room: &str,
        image: impl Into<Bytes>,
        options: &ImageOptions,
    ) -> Result<ReplyReceipt, Error> {
        self.inner.check_open()?;
        let image = image.into();
        self.inner.check_open()?;
        self.send_single_image(room, image, options.content_type.as_ref(), &options.meta)
            .await
    }

    async fn send_single_image(
        &self,
        room: &str,
        image: Bytes,
        explicit: Option<&MediaContentType>,
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        self.send_images(ReplyPayload::IMAGE_KIND, room, &[image], explicit, meta)
            .await
            .map_err(|error| error.static_context("send iris image"))
    }

    pub async fn send_multiple_images(
        &self,
        room: &str,
        images: &[Bytes],
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        self.send_reply(room, ReplyPayload::multiple_images(images), meta)
            .await
    }

    pub async fn send_file(
        &self,
        room: &str,
        file: &ReplyFile,
        options: &FileOptions,
    ) -> Result<ReplyReceipt, Error> {
        self.send_reply(room, ReplyPayload::file(file), &options.meta)
            .await
    }

    async fn send_text(
        &self,
        kind: &str,
        room: &str,
        data: &str,
        mentions: &[ReplyMention],
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        let checked = check_meta(meta).map_err(|error| error.context("validate send options"))?;
        let request = ReplyRequest {
            client_request_id: checked.client_request_id,
            kind,
            room,
            data,
            thread_id: checked.thread_id,
            mentions,
        };
        let call = Call::json_with(
            PATH_REPLY,
            checked.client_request_id.is_some(),
            request.capacity_hint(),
            |out| request.write_json(out),
        )?;
        let (status, response) = self.inner.request_typed(&call).await?;
        ReplyReceipt::from_response(status, response, room, kind)
    }

    async fn send_images(
        &self,
        kind: &str,
        room: &str,
        images: &[Bytes],
        explicit: Option<&MediaContentType>,
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        let checked =
            check_meta(meta).map_err(|error| error.static_context("validate send options"))?;
        multipart::validate_images(images)
            .map_err(|error| error.static_context("validate image payload"))?;
        let envelope = {
            let invalid_type = |error: Error| error.static_context("validate image content type");
            let first = first_image_part(&images[0], explicit).map_err(invalid_type)?;
            let mut storage;
            let parts = if images.len() == 1 {
                std::slice::from_ref(&first)
            } else {
                storage = [first; multipart::MAX_IMAGES_PER_REQUEST];
                let parts = &mut storage[..images.len()];
                for (index, data) in images.iter().enumerate().skip(1) {
                    let content_type = detect_image_content_type(data)
                        .ok_or_else(|| invalid_type(unrecognized_image(index)))?;
                    parts[index] = PartSpec {
                        index,
                        data,
                        content_type,
                        file_name: None,
                    };
                }
                parts
            };
            let metadata = encode_metadata(&MediaMetadata {
                client_request_id: checked.client_request_id,
                kind,
                room,
                thread_id: checked.thread_id,
                images: Some(parts),
                files: None,
            })?;
            multipart::image_envelope(boundary(&mut [0; BOUNDARY_LEN])?, metadata, parts)
                .map_err(|error| error.static_context("validate multipart envelope"))?
        };
        let call = Call::upload(envelope, checked.client_request_id.is_some())?;
        let (status, response) = self.inner.request_typed(&call).await?;
        ReplyReceipt::from_response(status, response, room, kind)
    }

    async fn send_reply_file(
        &self,
        kind: &str,
        room: &str,
        file: &ReplyFile,
        meta: &ReplyMeta,
    ) -> Result<ReplyReceipt, Error> {
        let checked = check_meta(meta).map_err(|error| error.context("validate send options"))?;
        let envelope = {
            let metadata = encode_metadata(&MediaMetadata {
                client_request_id: checked.client_request_id,
                kind,
                room,
                thread_id: checked.thread_id,
                images: None,
                files: Some([PartSpec {
                    index: 0,
                    data: file.data(),
                    content_type: file.content_type().as_str(),
                    file_name: Some(file.file_name()),
                }]),
            })?;
            multipart::file_envelope(boundary(&mut [0; BOUNDARY_LEN])?, metadata, file).map_err(
                |error| error.context(format!("post {PATH_REPLY}: create multipart body factory")),
            )?
        };
        let call = Call::upload(envelope, checked.client_request_id.is_some())?;
        let (status, response) = self.inner.request_typed(&call).await?;
        ReplyReceipt::from_response(status, response, room, kind)
    }
}
