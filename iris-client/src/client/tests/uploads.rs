use std::assert_matches;
use std::future::ready;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
use serde_json::json;

use super::support::{Recorded, Reply, Server, multipart, serve_protected, success_for};
use crate::error::{ErrorKind, chain_text};
use crate::hmac::sha256_hex;
use crate::mime::MediaContentType;
use crate::types::{
    FileOptions, ImageOptions, MentionUserId, ReplyFile, ReplyMention, ReplyMeta, ReplyPayload,
    TextOptions,
};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

async fn accepting() -> Server {
    serve_protected(|turn| ready(success_for(&turn.request))).await
}

fn meta(id: Option<&str>, thread: Option<&str>) -> ReplyMeta {
    let mut meta = ReplyMeta::new();
    if let Some(id) = id {
        meta =
            meta.with_client_request_id(crate::ClientRequestId::new(id).expect("valid client id"));
    }
    if let Some(thread) = thread {
        meta = meta.with_thread_id(thread);
    }
    meta
}

fn last(server: &Server) -> Recorded {
    server.protected().pop().expect("a protected request")
}

#[tokio::test]
async fn text_reply_carries_thread_id_and_mentions() {
    let server = accepting().await;
    let client = server.client();
    let mention =
        ReplyMention::by_nickname(MentionUserId::Number(123_456_789), "홍길동").expect("mention");
    let options = TextOptions::new()
        .with_meta(meta(Some("chatbotrs:log-42:reply-v1"), Some("12345")))
        .with_mentions(vec![mention]);
    client
        .send_message("room-a", "@홍길동 hello", &options)
        .await
        .expect("accepted");
    assert_eq!(
        last(&server).json(),
        json!({
            "clientRequestId": "chatbotrs:log-42:reply-v1",
            "type": "text",
            "room": "room-a",
            "data": "@홍길동 hello",
            "threadId": "12345",
            "mentions": [{"userId": 123_456_789, "nickname": "홍길동"}],
        })
    );
}

#[tokio::test]
async fn send_reply_dispatches_all_payload_variants() {
    let server = accepting().await;
    let client = server.client();
    let file =
        ReplyFile::new("note.txt", "text/plain", Bytes::from_static(b"hi")).expect("valid file");
    let images = [Bytes::from_static(PNG), Bytes::from_static(b"GIF89a")];
    let payloads = [
        ReplyPayload::text("hello", &[]),
        ReplyPayload::rich_text("**hi**", &[]),
        ReplyPayload::image(Bytes::from_static(PNG), None),
        ReplyPayload::multiple_images(&images),
        ReplyPayload::file(&file),
    ];
    for payload in payloads {
        client
            .send_reply(
                "room-a",
                payload,
                &meta(Some("chatbotrs:log-42:send"), None),
            )
            .await
            .expect("accepted");
    }
    assert_eq!(server.protected().len(), 5);
}

#[tokio::test]
async fn rich_text_keeps_exact_64_bit_mention_ids() {
    let server = accepting().await;
    let mention = ReplyMention::by_nickname(MentionUserId::Number(9_007_199_254_740_993), "홍길동")
        .expect("mention");
    let rich = TextOptions::new()
        .with_meta(meta(Some("chatbotrs:log-42:richtext-v1"), Some("12345")))
        .with_mentions(vec![mention]);
    server
        .client()
        .send_rich_text("room-a", "**굵게** ||스포일러||", &rich)
        .await
        .expect("accepted");
    let request = last(&server);
    let body = std::str::from_utf8(&request.body).expect("utf-8");
    assert!(body.contains(r#""userId":9007199254740993"#), "{body}");
    let value = request.json();
    assert_eq!(
        (value["type"].as_str(), value["data"].as_str()),
        (Some("richtext"), Some("**굵게** ||스포일러||"))
    );
}

#[tokio::test]
async fn invalid_options_are_rejected_before_transport() {
    let server = accepting().await;
    let client = server.client();
    let error = client
        .send_message(
            "room-a",
            "hello",
            &TextOptions::new().with_meta(meta(None, Some("abc"))),
        )
        .await
        .expect_err("thread id");
    assert!(
        chain_text(&error).contains("threadId must be numeric"),
        "{error}"
    );
    assert_eq!(server.requests().len(), 0);
}

#[tokio::test]
async fn image_format_errors_precede_transport() {
    let server = accepting().await;
    let client = server.client();
    let mp4 = Bytes::from_static(b"\x00\x00\x00\x18ftypmp42");
    let jpeg =
        ImageOptions::new().with_content_type(MediaContentType::parse("image/jpeg").expect("mime"));
    let octet = ImageOptions::new()
        .with_content_type(MediaContentType::parse("application/octet-stream").expect("mime"));
    let plain = ImageOptions::default();
    let garbage = Bytes::from_static(b"not an image");
    let cases = [
        (
            client
                .send_image("room-a", garbage.clone(), &plain)
                .await
                .err(),
            "iris: unrecognized image format",
        ),
        (
            client
                .send_multiple_images(
                    "room-a",
                    &[Bytes::from_static(PNG), garbage],
                    &ReplyMeta::default(),
                )
                .await
                .err(),
            "image 1: iris: unrecognized image format",
        ),
        (
            client
                .send_image("room-a", Bytes::from_static(PNG), &jpeg)
                .await
                .err(),
            r#"does not match detected image format "image/png""#,
        ),
        (
            client.send_image("room-a", mp4, &octet).await.err(),
            r#"unsupported image content type "application/octet-stream""#,
        ),
    ];
    for (error, expected) in cases {
        let message = error.map_or_default(|error| chain_text(&error));
        assert!(message.contains(expected), "{message}");
    }
    assert_eq!(server.requests().len(), 0);
}

#[tokio::test]
async fn full_batch_reports_payload_errors_before_the_first_unknown_format() {
    let server = accepting().await;
    let client = server.client();
    let mut images: [_; 8] = std::array::from_fn(|_| Bytes::from_static(PNG));
    let meta = ReplyMeta::new();
    for index in [7, 2] {
        images[index] = Bytes::from_static(b"invalid");
        let error = client
            .send_multiple_images("room-a", &images, &meta)
            .await
            .expect_err("unknown format");
        assert_matches!(
            error.kind(),
            ErrorKind::InvalidInput(message) if message == "iris: unrecognized image format",
        );
        assert_eq!(
            chain_text(&error),
            format!(
                "send iris multiple images: validate image content type: image {index}: iris: unrecognized image format"
            )
        );
    }
    images[7] = Bytes::new();
    let error = client
        .send_multiple_images("room-a", &images, &meta)
        .await
        .expect_err("empty image");
    assert_eq!(
        chain_text(&error),
        "send iris multiple images: validate image payload: iris: image 7 is empty"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn image_magic_bytes_distinguish_mp4_from_other_isobmff_and_truncated_headers() {
    let server = accepting().await;
    let client = server.client();
    for rejected in [
        b"\x89PNG".as_slice(),
        b"GIF8",
        b"\x00\x00\x00\x18ftypheic",
        b"\x00\x00\x00\x18ftypavif",
        b"\x00\x00\x00\x18ftypqt  ",
        b"\x00\x00\x00\x18ftypM4A ",
    ] {
        let error = client
            .send_image(
                "room-a",
                Bytes::copy_from_slice(rejected),
                &ImageOptions::default(),
            )
            .await
            .expect_err("rejected signature");
        assert!(
            chain_text(&error).contains("iris: unrecognized image format"),
            "{error}"
        );
    }
    assert_eq!(server.requests().len(), 0);

    for (accepted, expected_mime) in [
        (b"\x89PNG\r\n\x1a\n".as_slice(), "image/png"),
        (b"\xFF\xD8\xFF\xE0", "image/jpeg"),
        (b"RIFF\x00\x00\x00\x00WEBP", "image/webp"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"\x00\x00\x00\x18ftypmp41", "video/mp4"),
        (b"\x00\x00\x00\x18ftypmp42", "video/mp4"),
        (b"\x00\x00\x00\x18ftypisom", "video/mp4"),
        (b"\x00\x00\x00\x18ftypiso2", "video/mp4"),
        (b"\x00\x00\x00\x18ftypM4V ", "video/mp4"),
        (b"\x00\x00\x00\x18ftypavc1", "video/mp4"),
    ] {
        client
            .send_image(
                "room-a",
                Bytes::copy_from_slice(accepted),
                &ImageOptions::default(),
            )
            .await
            .expect("accepted signature");
        let request = last(&server);
        let parts = multipart(&request);
        assert_eq!(parts[1].header("Content-Type"), Some(expected_mime));
    }
}

fn assert_known_length(request: &Recorded) {
    let length: usize = request
        .header(&CONTENT_LENGTH)
        .expect("content length")
        .parse()
        .expect("number");
    assert_eq!(length, request.body.len());
    assert!(request.header(&TRANSFER_ENCODING).is_none());
}

#[tokio::test]
async fn single_image_is_sent_as_known_length_multipart() {
    let server = accepting().await;
    let mut payload = PNG.to_vec();
    payload.resize(PNG.len() + (1 << 20), b'A');
    let payload = Bytes::from(payload);
    server
        .client()
        .send_image(
            "room-b",
            payload.clone(),
            &ImageOptions::new().with_meta(meta(Some("chatbotrs:log-42:image-v1"), None)),
        )
        .await
        .expect("accepted");
    let request = last(&server);
    assert_known_length(&request);
    let parts = multipart(&request);
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0].header("Content-Disposition"),
        Some(r#"form-data; name="metadata""#)
    );
    let metadata = parts[0].json();
    assert_eq!(
        (
            metadata["type"].as_str(),
            metadata["room"].as_str(),
            metadata["clientRequestId"].as_str()
        ),
        (
            Some("image"),
            Some("room-b"),
            Some("chatbotrs:log-42:image-v1")
        )
    );
    assert_eq!(metadata["images"][0]["byteLength"], json!(payload.len()));
    assert_eq!(metadata["images"][0]["contentType"], json!("image/png"));
    assert_eq!(
        metadata["images"][0]["sha256Hex"],
        json!(sha256_hex(&payload))
    );
    assert_eq!(parts[1].header("Content-Type"), Some("image/png"));
    assert_eq!(parts[1].body, payload.as_ref());
}

#[tokio::test]
async fn explicit_mp4_content_type_is_preserved() {
    let server = accepting().await;
    let video =
        ImageOptions::new().with_content_type(MediaContentType::parse("video/mp4").expect("mime"));
    server
        .client()
        .send_image(
            "room-a",
            Bytes::from_static(b"\x00\x00\x00\x18ftypmp42"),
            &video,
        )
        .await
        .expect("accepted");
    let request = last(&server);
    let parts = multipart(&request);
    assert_eq!(
        parts[0].json()["images"][0]["contentType"],
        json!("video/mp4")
    );
    assert_eq!(parts[1].header("Content-Type"), Some("video/mp4"));
}

#[tokio::test]
async fn one_image_batch_preserves_multiple_kind_and_payload() {
    let server = accepting().await;
    let image = Bytes::from_static(b"GIF89a");
    server
        .client()
        .send_multiple_images("room-a", std::slice::from_ref(&image), &ReplyMeta::new())
        .await
        .expect("accepted");
    let request = last(&server);
    assert_known_length(&request);
    let parts = multipart(&request);
    assert_eq!(parts.len(), 2);
    let metadata = parts[0].json();
    assert_eq!(metadata["type"], "image_multiple");
    assert_eq!(metadata["images"][0]["sha256Hex"], sha256_hex(&image));
    assert_eq!(parts[1].header("Content-Type"), Some("image/gif"));
    assert_eq!(parts[1].body, image.as_ref());
}

#[tokio::test]
async fn multiple_images_keep_order_and_thread() {
    let server = accepting().await;
    let inputs: [(&[u8], &str); 8] = [
        (PNG, "image/png"),
        (b"\xff\xd8\xff\xe0", "image/jpeg"),
        (b"GIF89a", "image/gif"),
        (b"RIFF1234WEBP", "image/webp"),
        (b"\x00\x00\x00\x18ftypmp42", "video/mp4"),
        (b"\xff\xd8\xff\xe1", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"\x89PNG\r\n\x1a\nlast", "image/png"),
    ];
    let images = inputs.map(|(data, _)| Bytes::from_static(data));
    server
        .client()
        .send_multiple_images("room-c", &images, &meta(None, Some("999")))
        .await
        .expect("accepted");
    let request = last(&server);
    assert_known_length(&request);
    let parts = multipart(&request);
    assert_eq!(parts.len(), inputs.len() + 1);
    let metadata = parts[0].json();
    assert_eq!(
        (
            metadata["type"].as_str(),
            metadata["room"].as_str(),
            metadata["threadId"].as_str()
        ),
        (Some("image_multiple"), Some("room-c"), Some("999"))
    );
    let manifest = metadata["images"].as_array().expect("image manifest");
    assert_eq!(manifest.len(), inputs.len());
    for (index, (data, mime)) in inputs.into_iter().enumerate() {
        let part = &parts[index + 1];
        assert_eq!(part.body, data);
        assert_eq!(part.header("Content-Type"), Some(mime));
        assert_eq!(
            manifest[index],
            json!({
                "index": index,
                "byteLength": data.len(),
                "contentType": mime,
                "sha256Hex": sha256_hex(data),
            })
        );
    }
}

#[tokio::test]
async fn file_reply_follows_the_iris_multipart_contract() {
    let server = serve_protected(|_| {
        ready(Reply::json(202, r#"{"success":true,"delivery":"queued","requestId":"file-1","room":"room-a","type":"file"}"#))
    })
    .await;
    let file = ReplyFile::new(
        "분기 보고서 final.PDF",
        "Application/PDF",
        Bytes::from_static(b"quarterly-report"),
    )
    .expect("file");
    let accepted = server
        .client()
        .send_file(
            "room-a",
            &file,
            &FileOptions::new().with_meta(meta(Some("client:file:0001"), Some("456"))),
        )
        .await
        .expect("accepted");
    assert_eq!(accepted.request_id().as_str(), "file-1");
    let request = last(&server);
    assert_known_length(&request);
    let parts = multipart(&request);
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0].json(),
        json!({
            "clientRequestId": "client:file:0001",
            "type": "file",
            "room": "room-a",
            "threadId": "456",
            "files": [{
                "index": 0,
                "sha256Hex": sha256_hex(b"quarterly-report"),
                "byteLength": 16,
                "contentType": "application/pdf",
                "fileName": "분기 보고서 final.PDF",
            }],
        })
    );
    assert_eq!(
        parts[1].header("Content-Disposition"),
        Some(r#"form-data; name="file"; filename="분기 보고서 final.PDF""#)
    );
    assert_eq!(parts[1].header("Content-Type"), Some("application/pdf"));
    assert_eq!(parts[1].body, b"quarterly-report");
}
