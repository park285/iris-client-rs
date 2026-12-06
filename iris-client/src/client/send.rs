use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use bytes::Bytes;
use http::Method;

use super::exchange::Prepared;
use super::{
    Client, MIME_IMAGE_PNG, PATH_REPLY, ReplyFile, SendOptions, json_prepared,
    validate_client_request_id,
};
use crate::error::Error;
use crate::hmac::{hex, sha256_hex};
use crate::multipart::{self, Envelope};
use crate::types::{MediaMetadata, PartSpec, ReplyAcceptedResponse, ReplyMention, ReplyRequest};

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
        return Err(Error::message("iris: threadId must not be blank"));
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::message(format!(
            "iris: threadId must be numeric, got {thread_id:?}"
        )));
    }
    Ok(trimmed)
}

fn checked_mention(mention: &ReplyMention) -> Result<ReplyMention, Error> {
    let user_id = mention.user_id.normalized().map_err(Error::message)?;
    if mention.len < 0 {
        return Err(Error::message(format!(
            "iris: mention len must be positive, got {}",
            mention.len
        )));
    }
    let has_nickname = !mention.nickname.trim().is_empty();
    let has_range = !mention.at.is_empty() && mention.len > 0;
    if !has_nickname && !has_range {
        return Err(Error::message("iris: mention requires nickname or at/len"));
    }
    if let Some(position) = mention.at.iter().find(|position| **position <= 0) {
        return Err(Error::message(format!(
            "iris: mention at positions must be positive, got {position}"
        )));
    }
    Ok(ReplyMention {
        user_id,
        ..mention.clone()
    })
}

struct Checked<'a> {
    client_request_id: Option<&'a str>,
    thread_id: Option<&'a str>,
    mentions: Vec<ReplyMention>,
}

fn check_send_options(options: &SendOptions) -> Result<Checked<'_>, Error> {
    let client_request_id = match options.client_request_id.as_deref() {
        Some(id) => {
            validate_client_request_id(id)?;
            Some(id.trim())
        }
        None => None,
    };
    let thread_id = options
        .thread_id
        .as_deref()
        .map(thread_id_value)
        .transpose()?;
    let mentions = options
        .mentions
        .iter()
        .map(checked_mention)
        .collect::<Result<_, _>>()?;
    Ok(Checked {
        client_request_id,
        thread_id,
        mentions,
    })
}

const IMAGE_CONTENT_TYPE_ONLY_FOR_SEND_IMAGE: &str =
    "iris: image_content_type is supported only for send_image";

fn detect_image_content_type(data: &[u8]) -> Result<&'static str, Error> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Ok(MIME_IMAGE_PNG),
        [0xFF, 0xD8, 0xFF, ..] => Ok("image/jpeg"),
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
        ] => Ok("image/webp"),
        [b'G', b'I', b'F', b'8', ..] => Ok("image/gif"),
        [_, _, _, _, b'f', b't', b'y', b'p', _, _, _, _, ..] => Ok("video/mp4"),
        _ => Err(Error::message("iris: unrecognized image format")),
    }
}

fn normalize_media_content_type(content_type: &str) -> Result<&'static str, Error> {
    let trimmed = content_type.trim();
    let essence = trimmed.split_once(';').map_or(trimmed, |(head, _)| head);
    let normalized = essence.trim().to_lowercase();
    ALLOWED_MEDIA_TYPES
        .into_iter()
        .find(|allowed| *allowed == normalized)
        .ok_or_else(|| {
            Error::message(format!(
                "iris: unsupported image content type {content_type:?}"
            ))
        })
}

fn image_content_types(
    images: &[Bytes],
    explicit: Option<&str>,
) -> Result<Vec<&'static str>, Error> {
    let detected = images
        .iter()
        .enumerate()
        .map(|(index, image)| {
            detect_image_content_type(image)
                .map_err(|error| error.context(&format!("image {index}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some(explicit) = explicit else {
        return Ok(detected);
    };
    let normalized = normalize_media_content_type(explicit)?;
    if images.len() != 1 {
        return Err(Error::message(IMAGE_CONTENT_TYPE_ONLY_FOR_SEND_IMAGE));
    }
    if normalized != detected[0] {
        return Err(Error::message(format!(
            "iris: imageContentType {normalized:?} does not match detected image format {:?}",
            detected[0]
        )));
    }
    Ok(detected)
}

fn validate_image_options(options: &SendOptions) -> Result<(), Error> {
    if let Some(content_type) = &options.image_content_type {
        normalize_media_content_type(content_type)?;
    }
    if !options.mentions.is_empty() {
        return Err(Error::message(
            "iris: mentions are supported only for text and richtext replies",
        ));
    }
    Ok(())
}

fn validate_file_options(options: &SendOptions) -> Result<(), Error> {
    if options.image_content_type.is_some() {
        return Err(Error::message(IMAGE_CONTENT_TYPE_ONLY_FOR_SEND_IMAGE));
    }
    if !options.mentions.is_empty() {
        return Err(Error::message(
            "iris: mentions are supported only for text and richtext replies",
        ));
    }
    Ok(())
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

struct TextReply<'a> {
    kind: &'a str,
    room: &'a str,
    data: &'a str,
}

struct ImageReply<'a> {
    kind: &'a str,
    room: &'a str,
    images: &'a [Bytes],
    content_types: &'a [&'static str],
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

impl Client {
    pub async fn send_message(
        &self,
        room: &str,
        message: &str,
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let reply = TextReply {
            kind: MSG_TYPE_TEXT,
            room,
            data: message,
        };
        self.send_text(&reply, options)
            .await
            .map_err(|error| error.context("send iris reply"))
    }

    pub async fn send_rich_text(
        &self,
        room: &str,
        markdown: &str,
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let reply = TextReply {
            kind: MSG_TYPE_RICH_TEXT,
            room,
            data: markdown,
        };
        self.send_text(&reply, options)
            .await
            .map_err(|error| error.context("send iris reply-richtext"))
    }

    async fn send_text(
        &self,
        reply: &TextReply<'_>,
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked =
            check_send_options(options).map_err(|error| error.context("validate send options"))?;
        if options.image_content_type.is_some() {
            let error = Error::message(IMAGE_CONTENT_TYPE_ONLY_FOR_SEND_IMAGE);
            return Err(error.context("validate send options"));
        }
        let request = ReplyRequest {
            client_request_id: checked.client_request_id,
            kind: reply.kind,
            room: reply.room,
            data: reply.data,
            thread_id: checked.thread_id,
            mentions: checked.mentions,
        };
        let prepared = json_prepared(PATH_REPLY, &request)?;
        self.inner
            .post_reply(&prepared, checked.client_request_id.is_some())
            .await
    }

    pub async fn send_image(
        &self,
        room: &str,
        image: impl Into<Bytes>,
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked =
            check_send_options(options).map_err(|error| error.context("validate send options"))?;
        validate_image_options(options).map_err(|error| error.context("validate send options"))?;
        let images = [image.into()];
        multipart::validate_images(&images)
            .map_err(|error| error.context("validate image payload"))?;
        let content_types = image_content_types(&images, options.image_content_type.as_deref())
            .map_err(|error| error.context("validate image content type"))?;
        let reply = ImageReply {
            kind: MSG_TYPE_IMAGE,
            room,
            images: &images,
            content_types: &content_types,
        };
        self.send_images(&reply, &checked)
            .await
            .map_err(|error| error.context("send iris image"))
    }

    pub async fn send_multiple_images(
        &self,
        room: &str,
        images: &[Bytes],
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked =
            check_send_options(options).map_err(|error| error.context("validate send options"))?;
        validate_image_options(options).map_err(|error| error.context("validate send options"))?;
        multipart::validate_images(images)
            .map_err(|error| error.context("validate image payloads"))?;
        if options.image_content_type.is_some() {
            let error = Error::message(IMAGE_CONTENT_TYPE_ONLY_FOR_SEND_IMAGE);
            return Err(error.context("validate image content type"));
        }
        let content_types = image_content_types(images, None)
            .map_err(|error| error.context("validate image content type"))?;
        let reply = ImageReply {
            kind: MSG_TYPE_IMAGE_MULTIPLE,
            room,
            images,
            content_types: &content_types,
        };
        self.send_images(&reply, &checked)
            .await
            .map_err(|error| error.context("send iris multiple images"))
    }

    async fn send_images(
        &self,
        reply: &ImageReply<'_>,
        checked: &Checked<'_>,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let metadata = MediaMetadata {
            client_request_id: checked.client_request_id,
            kind: reply.kind,
            room: reply.room,
            thread_id: checked.thread_id,
            images: Some(image_manifest(reply.images, reply.content_types)),
            files: None,
        };
        let metadata = serde_json::to_vec(&metadata)
            .map_err(|error| Error::caused(format!("post {PATH_REPLY}: encode metadata"), error))?;
        let envelope = multipart::image_envelope(
            &boundary()?,
            Bytes::from(metadata),
            reply.images,
            reply.content_types,
        )
        .map_err(|error| error.context("validate multipart envelope"))?;
        self.inner
            .post_reply(
                &envelope_prepared(envelope),
                checked.client_request_id.is_some(),
            )
            .await
    }

    pub async fn send_file(
        &self,
        room: &str,
        file: &ReplyFile,
        options: &SendOptions,
    ) -> Result<ReplyAcceptedResponse, Error> {
        let checked =
            check_send_options(options).map_err(|error| error.context("validate send options"))?;
        validate_file_options(options).map_err(|error| error.context("validate send options"))?;
        let content_type = multipart::normalize_reply_file(file)
            .map_err(|error| error.context("validate file payload"))?;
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
                content_type: &content_type,
                file_name: Some(file.file_name()),
            }]),
        };
        let metadata = serde_json::to_vec(&metadata)
            .map_err(|error| Error::caused(format!("post {PATH_REPLY}: encode metadata"), error))?;
        let envelope = multipart::file_envelope(&boundary()?, &metadata, file, &content_type)
            .map_err(|error| {
                error.context(&format!("post {PATH_REPLY}: create multipart body factory"))
            })?;
        self.inner
            .post_reply(
                &envelope_prepared(envelope),
                checked.client_request_id.is_some(),
            )
            .await
            .map_err(|error| error.context("send iris file"))
    }
}
