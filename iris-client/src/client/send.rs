use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use bytes::Bytes;
use http::Method;

use super::exchange::Prepared;
use super::{Client, MIME_IMAGE_PNG, PATH_REPLY, json_prepared, validate_client_request_id};
use crate::error::Error;
use crate::hmac::{hex, sha256_hex};
use crate::mime::MediaContentType;
use crate::multipart::{self, Envelope};
use crate::types::{
    FileOptions, ImageOptions, MediaMetadata, PartSpec, ReplyAcceptedResponse, ReplyFile,
    ReplyMention, ReplyMeta, ReplyPayload, ReplyRequest, TextOptions,
};

const MSG_TYPE_TEXT: &str = "text";
const MSG_TYPE_RICH_TEXT: &str = "richtext";
const MSG_TYPE_IMAGE: &str = "image";
const MSG_TYPE_IMAGE_MULTIPLE: &str = "image_multiple";
const MSG_TYPE_FILE: &str = "file";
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
    let client_request_id = match meta.client_request_id.as_deref() {
        Some(id) => {
            validate_client_request_id(id)?;
            Some(id.trim())
        }
        None => None,
    };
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

fn detect_image_content_type(data: &[u8]) -> Result<MediaContentType, Error> {
    match data {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => {
            Ok(MediaContentType::from_static(MIME_IMAGE_PNG))
        }
        [0xFF, 0xD8, 0xFF, ..] => Ok(MediaContentType::from_static("image/jpeg")),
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
        ] => Ok(MediaContentType::from_static("image/webp")),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => {
            Ok(MediaContentType::from_static("image/gif"))
        }
        [_, _, _, _, b'f', b't', b'y', b'p', b0, b1, b2, b3, ..]
            if is_mp4_brand([*b0, *b1, *b2, *b3]) =>
        {
            Ok(MediaContentType::from_static("video/mp4"))
        }
        _ => Err(Error::invalid_input("iris: unrecognized image format")),
    }
}

fn ensure_allowed_media_type(content_type: &MediaContentType) -> Result<&'static str, Error> {
    ALLOWED_MEDIA_TYPES
        .into_iter()
        .find(|allowed| *allowed == content_type.as_str())
        .ok_or_else(|| {
            Error::invalid_input(format!(
                "iris: unsupported image content type {:?}",
                content_type.as_str()
            ))
        })
}

fn detect_image_types(
    images: &[Bytes],
    explicit: Option<&MediaContentType>,
) -> Result<Vec<&'static str>, Error> {
    let explicit = explicit.map(ensure_allowed_media_type).transpose()?;
    let detected = images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            detect_image_content_type(image)
                .and_then(|ct| ensure_allowed_media_type(&ct))
                .map_err(|error| error.context(format!("image {index}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(expected) = explicit
        && detected.first().is_some_and(|actual| *actual != expected)
    {
        return Err(Error::invalid_input(format!(
            "iris: imageContentType {expected:?} does not match detected image format {:?}",
            detected[0]
        )));
    }
    Ok(detected)
}

fn boundary() -> Result<String, Error> {
    let mut random = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("iris: secure random source failed"))?;
    Ok(hex(&random))
}

fn envelope_prepared(envelope: Envelope) -> Prepared {
    Prepared {
        method: Method::POST,
        path: PATH_REPLY.to_owned(),
        body: envelope.chunks,
        body_sha256: envelope.body_sha256,
        content_type: Some(envelope.content_type),
    }
}

fn image_manifest<'a>(images: &[Bytes], content_types: &[&'a str]) -> Vec<PartSpec<'a>> {
    images
        .iter()
        .zip(content_types)
        .enumerate()
        .map(|(index, (image, content_type))| PartSpec {
            index,
            sha256_hex: sha256_hex(image),
            byte_length: image.len(),
            content_type,
            file_name: None,
        })
        .collect()
}

struct TextReply<'a> {
    kind: &'a str,
    room: &'a str,
    data: &'a str,
    mentions: &'a [ReplyMention],
}

impl<'a> TextReply<'a> {
    const fn text(room: &'a str, data: &'a str, mentions: &'a [ReplyMention]) -> Self {
        Self {
            kind: MSG_TYPE_TEXT,
            room,
            data,
            mentions,
        }
    }

    const fn rich_text(room: &'a str, data: &'a str, mentions: &'a [ReplyMention]) -> Self {
        Self {
            kind: MSG_TYPE_RICH_TEXT,
            room,
            data,
            mentions,
        }
    }
}

struct ImageRequest<'a> {
    kind: &'a str,
    images: &'a [Bytes],
    explicit: Option<&'a MediaContentType>,
}

impl<'a> ImageRequest<'a> {
    const fn single(images: &'a [Bytes], explicit: Option<&'a MediaContentType>) -> Self {
        Self {
            kind: MSG_TYPE_IMAGE,
            images,
            explicit,
        }
    }

    const fn multiple(images: &'a [Bytes]) -> Self {
        Self {
            kind: MSG_TYPE_IMAGE_MULTIPLE,
            images,
            explicit: None,
        }
    }
}

struct ImageBatch<'a> {
    kind: &'a str,
    room: &'a str,
    images: &'a [Bytes],
    content_types: &'a [&'a str],
}

impl Client {
    pub async fn send_reply(
        &self,
        room: &str,
        payload: ReplyPayload<'_>,
        meta: &ReplyMeta,
    ) -> Result<ReplyAcceptedResponse, Error> {
        self.inner.check_open()?;
        match payload {
            ReplyPayload::Text { text, mentions } => self
                .send_text(&TextReply::text(room, text, mentions), meta)
                .await
                .map_err(|error| error.context("send iris reply")),
            ReplyPayload::RichText { markdown, mentions } => self
                .send_text(&TextReply::rich_text(room, markdown, mentions), meta)
                .await
                .map_err(|error| error.context("send iris reply-richtext")),
            ReplyPayload::Image { data, content_type } => self
                .send_images(
                    room,
                    &ImageRequest::single(&[data], content_type.as_ref()),
                    meta,
                )
                .await
                .map_err(|error| error.context("send iris image")),
            ReplyPayload::MultipleImages { images } => self
                .send_images(room, &ImageRequest::multiple(images), meta)
                .await
                .map_err(|error| error.context("send iris multiple images")),
            ReplyPayload::File { file } => self
                .send_reply_file(room, file, meta)
                .await
                .map_err(|error| error.context("send iris file")),
        }
    }

    pub async fn send_message(
        &self,
        room: &str,
        message: &str,
        options: &TextOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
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
    ) -> Result<ReplyAcceptedResponse, Error> {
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
    ) -> Result<ReplyAcceptedResponse, Error> {
        self.inner.check_open()?;
        self.send_reply(
            room,
            ReplyPayload::image(image.into(), options.content_type.clone()),
            &options.meta,
        )
        .await
    }

    pub async fn send_multiple_images(
        &self,
        room: &str,
        images: &[Bytes],
        meta: &ReplyMeta,
    ) -> Result<ReplyAcceptedResponse, Error> {
        self.send_reply(room, ReplyPayload::multiple_images(images), meta)
            .await
    }

    pub async fn send_file(
        &self,
        room: &str,
        file: &ReplyFile,
        options: &FileOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        self.send_reply(room, ReplyPayload::file(file), &options.meta)
            .await
    }

    async fn send_text(
        &self,
        reply: &TextReply<'_>,
        meta: &ReplyMeta,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked = check_meta(meta).map_err(|error| error.context("validate send options"))?;
        let request = ReplyRequest {
            client_request_id: checked.client_request_id,
            kind: reply.kind,
            room: reply.room,
            data: reply.data,
            thread_id: checked.thread_id,
            mentions: reply.mentions.to_vec(),
        };
        let prepared = json_prepared(PATH_REPLY, &request)?;
        self.inner
            .post_reply(&prepared, checked.client_request_id.is_some())
            .await
    }

    async fn send_images(
        &self,
        room: &str,
        request: &ImageRequest<'_>,
        meta: &ReplyMeta,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked = check_meta(meta).map_err(|error| error.context("validate send options"))?;
        multipart::validate_images(request.images)
            .map_err(|error| error.context("validate image payload"))?;
        let content_types = detect_image_types(request.images, request.explicit)
            .map_err(|error| error.context("validate image content type"))?;
        self.post_images(
            &ImageBatch {
                kind: request.kind,
                room,
                images: request.images,
                content_types: &content_types,
            },
            &checked,
        )
        .await
    }

    async fn post_images(
        &self,
        batch: &ImageBatch<'_>,
        checked: &CheckedMeta<'_>,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let metadata = MediaMetadata {
            client_request_id: checked.client_request_id,
            kind: batch.kind,
            room: batch.room,
            thread_id: checked.thread_id,
            images: Some(image_manifest(batch.images, batch.content_types)),
            files: None,
        };
        let metadata = serde_json::to_vec(&metadata)
            .map_err(|error| Error::caused(format!("post {PATH_REPLY}: encode metadata"), error))?;
        let envelope = multipart::image_envelope(
            &boundary()?,
            Bytes::from(metadata),
            batch.images,
            batch.content_types,
        )
        .map_err(|error| error.context("validate multipart envelope"))?;
        self.inner
            .post_reply(
                &envelope_prepared(envelope),
                checked.client_request_id.is_some(),
            )
            .await
    }

    async fn send_reply_file(
        &self,
        room: &str,
        file: &ReplyFile,
        meta: &ReplyMeta,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked = check_meta(meta).map_err(|error| error.context("validate send options"))?;
        let metadata = MediaMetadata {
            client_request_id: checked.client_request_id,
            kind: MSG_TYPE_FILE,
            room,
            thread_id: checked.thread_id,
            images: None,
            files: Some(vec![PartSpec {
                index: 0,
                sha256_hex: sha256_hex(file.data()),
                byte_length: file.data().len(),
                content_type: file.content_type().as_str(),
                file_name: Some(file.file_name()),
            }]),
        };
        let metadata = serde_json::to_vec(&metadata)
            .map_err(|error| Error::caused(format!("post {PATH_REPLY}: encode metadata"), error))?;
        let envelope =
            multipart::file_envelope(&boundary()?, &metadata, file).map_err(|error| {
                error.context(format!("post {PATH_REPLY}: create multipart body factory"))
            })?;
        self.inner
            .post_reply(
                &envelope_prepared(envelope),
                checked.client_request_id.is_some(),
            )
            .await
    }
}
