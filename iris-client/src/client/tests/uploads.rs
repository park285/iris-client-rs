use std::future::ready;

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
use serde_json::json;

use super::support::{ACCEPTED, Recorded, Reply, Server, constant, multipart, serve_protected};
use crate::client::{ReplyFile, SendOptions};
use crate::error::chain_text;
use crate::hmac::sha256_hex;
use crate::types::{MentionUserId, ReplyMention};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

async fn accepting() -> Server {
    constant(|| Reply::json(200, ACCEPTED)).await
}

fn options(id: Option<&str>, thread: Option<&str>) -> SendOptions {
    SendOptions {
        client_request_id: id.map(str::to_owned),
        thread_id: thread.map(str::to_owned),
        ..SendOptions::default()
    }
}

fn last(server: &Server) -> Recorded {
    server.protected().pop().expect("a protected request")
}

#[tokio::test]
async fn text_reply_carries_thread_id_and_mentions() {
    let server = accepting().await;
    let client = server.client();
    let mut with_mentions = options(Some("chatbotgo:log-42:reply-v1"), Some("12345"));
    with_mentions.mentions = vec![ReplyMention {
        user_id: MentionUserId::Number(123_456_789),
        nickname: "홍길동".to_owned(),
        ..ReplyMention::default()
    }];
    client
        .send_message("room-a", "@홍길동 hello", &with_mentions)
        .await
        .expect("accepted");
    assert_eq!(
        last(&server).json(),
        json!({
            "clientRequestId": "chatbotgo:log-42:reply-v1",
            "type": "text",
            "room": "room-a",
            "data": "@홍길동 hello",
            "threadId": "12345",
            "mentions": [{"userId": 123_456_789, "nickname": "홍길동"}],
        })
    );
}

#[tokio::test]
async fn rich_text_keeps_exact_64_bit_mention_ids() {
    let server = accepting().await;
    let mut rich = options(Some("chatbotgo:log-42:richtext-v1"), Some("12345"));
    rich.mentions = vec![ReplyMention {
        user_id: MentionUserId::Number(9_007_199_254_740_993),
        nickname: "홍길동".to_owned(),
        ..ReplyMention::default()
    }];
    server
        .client()
        .send_rich_text("room-a", "**굵게** ||스포일러||", &rich)
        .await
        .expect("accepted");
    let request = last(&server);
    let body = String::from_utf8(request.body.to_vec()).expect("utf-8");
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
        .send_message("room-a", "hello", &options(None, Some("abc")))
        .await
        .expect_err("thread id");
    assert!(
        chain_text(&error).contains("threadId must be numeric"),
        "{error}"
    );
    let mentioned = SendOptions {
        mentions: vec![ReplyMention {
            user_id: MentionUserId::Number(1),
            nickname: "a".to_owned(),
            ..ReplyMention::default()
        }],
        ..SendOptions::default()
    };
    assert!(
        client
            .send_image("room-a", Bytes::from_static(PNG), &mentioned)
            .await
            .is_err()
    );
    let typed = SendOptions {
        image_content_type: Some("image/png".to_owned()),
        ..SendOptions::default()
    };
    for error in [
        client.send_message("room-a", "hello", &typed).await.err(),
        client
            .send_rich_text("room-a", "**hi**", &typed)
            .await
            .err(),
    ] {
        let error = error.expect("text replies reject image_content_type");
        assert!(
            chain_text(&error).contains("image_content_type is supported only for send_image"),
            "{error}"
        );
    }
    assert_eq!(server.requests().len(), 0);
}

#[tokio::test]
async fn image_format_errors_precede_transport() {
    let server = accepting().await;
    let client = server.client();
    let mp4 = Bytes::from_static(b"\x00\x00\x00\x18ftypmp42");
    let jpeg = SendOptions {
        image_content_type: Some("image/jpeg".to_owned()),
        ..SendOptions::default()
    };
    let octet = SendOptions {
        image_content_type: Some("application/octet-stream".to_owned()),
        ..SendOptions::default()
    };
    let plain = SendOptions::default();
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
                .send_multiple_images("room-a", &[Bytes::from_static(PNG), garbage], &plain)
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
            &options(Some("chatbotgo:log-42:image-v1"), None),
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
            Some("chatbotgo:log-42:image-v1")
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
    let video = SendOptions {
        image_content_type: Some("video/mp4".to_owned()),
        ..SendOptions::default()
    };
    server
        .client()
        .send_image(
            "room-a",
            Bytes::from_static(b"\x00\x00\x00\x18ftypmp42"),
            &video,
        )
        .await
        .expect("accepted");
    let parts = multipart(&last(&server));
    assert_eq!(
        parts[0].json()["images"][0]["contentType"],
        json!("video/mp4")
    );
    assert_eq!(parts[1].header("Content-Type"), Some("video/mp4"));
}

#[tokio::test]
async fn multiple_images_keep_order_and_thread() {
    let server = accepting().await;
    let first = Bytes::from([PNG, b"img1"].concat());
    let second = Bytes::from([PNG, b"img2"].concat());
    server
        .client()
        .send_multiple_images(
            "room-c",
            &[first.clone(), second.clone()],
            &options(None, Some("999")),
        )
        .await
        .expect("accepted");
    let parts = multipart(&last(&server));
    assert_eq!(parts.len(), 3);
    let metadata = parts[0].json();
    assert_eq!(
        (
            metadata["type"].as_str(),
            metadata["room"].as_str(),
            metadata["threadId"].as_str()
        ),
        (Some("image_multiple"), Some("room-c"), Some("999"))
    );
    assert_eq!(metadata["images"][1]["index"], json!(1));
    assert_eq!(
        (parts[1].body.as_slice(), parts[2].body.as_slice()),
        (first.as_ref(), second.as_ref())
    );
}

#[tokio::test]
async fn file_reply_follows_the_iris_multipart_contract() {
    let server = serve_protected(|_| {
        ready(Reply::json(200, r#"{"success":true,"delivery":"queued","requestId":"file-1","room":"room-a","type":"file"}"#))
    })
    .await;
    let file = ReplyFile::new(
        "분기 보고서 final.PDF",
        "Application/PDF",
        Bytes::from_static(b"quarterly-report"),
    );
    let accepted = server
        .client()
        .send_file(
            "room-a",
            &file,
            &options(Some("client:file:0001"), Some("456")),
        )
        .await
        .expect("accepted");
    assert_eq!(accepted.kind, "file");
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

#[tokio::test]
async fn unsafe_file_name_is_rejected_before_transport() {
    let server = accepting().await;
    let file = ReplyFile::new("../secret.txt", "text/plain", Bytes::from_static(b"x"));
    let error = server
        .client()
        .send_file("room-a", &file, &SendOptions::default())
        .await
        .expect_err("unsafe name");
    assert!(chain_text(&error).contains("invalid file name"), "{error}");
    assert_eq!(server.requests().len(), 0);
}
