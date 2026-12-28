use std::time::Duration;

use bytes::Bytes;
use http::header::RETRY_AFTER;

use super::support::{ACCEPTED, Reply, Server, serve_protected};
use crate::error::{
    Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, chain_text,
};
use crate::types::{FileOptions, ImageOptions, ReplyFile, ReplyMeta, TextOptions};
use crate::{ReplyConflict, ReplyReceipt};

const CLIENT_REQUEST_ID: &str = "chatbotrs:log-42:reply-v1";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\npayload";

fn keyed() -> TextOptions {
    TextOptions::new().with_client_request_id(
        crate::ClientRequestId::new(CLIENT_REQUEST_ID).expect("valid client id"),
    )
}

async fn send(server: &Server, options: &TextOptions) -> Result<ReplyReceipt, Error> {
    server
        .client()
        .send_message("room-a", "hello", options)
        .await
}

async fn first_attempt_aborts() -> Server {
    serve_protected(|turn| async move {
        if turn.attempt == 1 {
            Reply::Abort
        } else {
            Reply::json(202, ACCEPTED)
        }
    })
    .await
}

#[tokio::test]
async fn rate_limited_reply_is_sent_once_and_keeps_retry_after() {
    let server =
        serve_protected(|_| async { Reply::json(429, "{}").header(RETRY_AFTER, "2") }).await;
    let error = send(&server, &keyed()).await.expect_err("rate limited");
    assert!(error.is_rate_limited() && error.is_retryable(), "{error}");
    let failure = error.http_error().expect("http error");
    assert_eq!(
        (failure.status(), failure.retry_after()),
        (429, Some(Duration::from_secs(2)))
    );
    assert_eq!(server.attempts(), 1);
}

#[tokio::test]
async fn server_errors_are_classified_without_resending() {
    for (status, retryable) in [(503, true), (500, true), (400, false)] {
        let server = serve_protected(move |_| async move { Reply::text(status, "down") }).await;
        let error = send(&server, &keyed()).await.expect_err("status");
        assert_eq!(error.is_retryable(), retryable, "{status}: {error}");
        assert_eq!(server.attempts(), 1, "{status}");
    }
}

#[tokio::test]
async fn non_success_statuses_are_errors() {
    for status in [300, 304] {
        let server = serve_protected(move |_| async move { Reply::text(status, "") }).await;
        assert!(send(&server, &TextOptions::default()).await.is_err());
    }
}

#[tokio::test]
async fn transport_failure_is_retryable_only_with_client_request_id() {
    let keyed_server = first_attempt_aborts().await;
    let error = send(&keyed_server, &keyed()).await.expect_err("aborted");
    assert!(error.is_transport() && error.is_retryable(), "{error}");
    assert_eq!(keyed_server.attempts(), 1);
    let bare_server = first_attempt_aborts().await;
    let error = send(&bare_server, &TextOptions::default())
        .await
        .expect_err("aborted");
    assert!(error.is_transport() && !error.is_retryable(), "{error}");
    assert_eq!(bare_server.attempts(), 1);
}

#[tokio::test]
async fn file_replies_are_sent_once() {
    let file = ReplyFile::new(
        "payload.bin",
        "application/octet-stream",
        Bytes::from_static(b"payload"),
    )
    .expect("file");
    let server = first_attempt_aborts().await;
    let error = server
        .client()
        .send_file(
            "room-a",
            &file,
            &FileOptions::new().with_client_request_id(
                crate::ClientRequestId::new(CLIENT_REQUEST_ID).expect("valid client id"),
            ),
        )
        .await
        .expect_err("aborted");
    assert!(error.is_transport() && error.is_retryable(), "{error}");
    assert_eq!(server.attempts(), 1);
}

#[tokio::test]
async fn idempotent_reads_are_retryable_transport_failures() {
    let server = serve_protected(|_| async { Reply::Abort }).await;
    let error = server.client().get_rooms().await.expect_err("aborted");
    assert!(error.is_transport() && error.is_retryable(), "{error}");
}

#[tokio::test]
async fn error_responses_carry_operation_context() {
    let server = serve_protected(|_| async { Reply::text(500, "boom") }).await;
    let client = server.client();
    let images = [Bytes::from_static(PNG), Bytes::from_static(PNG)];
    let cases = [
        (
            client
                .send_message("room-a", "hello", &TextOptions::default())
                .await
                .err(),
            "send iris reply: post /reply: iris /reply returned 500: boom",
        ),
        (
            client
                .send_image("room-a", Bytes::from_static(PNG), &ImageOptions::default())
                .await
                .err(),
            "send iris image: post /reply: iris /reply returned 500: boom",
        ),
        (
            client
                .send_multiple_images("room-a", &images, &ReplyMeta::default())
                .await
                .err(),
            "send iris multiple images: post /reply: iris /reply returned 500: boom",
        ),
        (
            client.get_rooms().await.err(),
            "iris /rooms returned 500: boom",
        ),
    ];
    for (error, expected) in cases {
        let message = error.map_or_default(|error| chain_text(&error));
        assert!(message.contains(expected), "{message}");
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplyConflicts<'a> {
    status: u16,
    previous_failed: &'a str,
    room_not_joined: serde_json::Value,
    outcome_unknown: &'a str,
    payload_mismatch: &'a str,
}

#[tokio::test]
async fn admission_conflicts_keep_their_code() {
    let contract: ReplyConflicts<'static> =
        serde_json::from_str(include_str!("../../../testdata/reply_conflicts.json"))
            .expect("reply conflict contract");
    let status = contract.status;
    for (wire, code, reissue) in [
        (
            contract.previous_failed,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED,
            true,
        ),
        (
            contract.outcome_unknown,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
            false,
        ),
        (
            contract.payload_mismatch,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            false,
        ),
        (
            "CLIENT_REQUEST_ID_ALREADY_EXISTS",
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
            false,
        ),
    ] {
        let server = serve_protected(move |_| async move {
            let body = serde_json::json!({"message": "conflict", "code": wire});
            Reply::json(status, body.to_string())
        })
        .await;
        let error = send(&server, &keyed()).await.expect_err("conflict");
        assert_eq!(error.http_error_code(), Some(code));
        assert!(!error.is_transport(), "{error}");
        assert_eq!(error.http_error().map(HttpError::status), Some(409));
        assert_eq!(error.is_reissuable_reply(), reissue);
        assert_eq!(server.attempts(), 1);
    }
    let body = contract.room_not_joined.to_string();
    let server = super::support::constant(move || Reply::json(409, body.clone())).await;
    let error = send(&server, &keyed()).await.unwrap_err();
    assert_eq!(error.reply_conflict(), Some(ReplyConflict::RoomNotJoined));
    assert!(!error.is_reissuable_reply());
    assert_eq!(
        error
            .http_error()
            .unwrap()
            .failed_request_id()
            .unwrap()
            .as_str(),
        "reply-123"
    );
}

#[tokio::test]
async fn an_unrecognized_failure_or_malformed_identity_does_not_permit_reissue() {
    for field in [
        r#""reason":"future_failure""#,
        r#""reason":null"#,
        r#""reason":7"#,
        r#""reason":"room_not_joined","reason":"""#,
        r#""requestId":"../other""#,
    ] {
        let body = format!(r#"{{"code":"CLIENT_REQUEST_ID_FAILED",{field}}}"#);
        let server = super::support::constant(move || Reply::json(409, body.clone())).await;
        let error = send(&server, &keyed()).await.unwrap_err();
        assert!(!error.is_reissuable_reply(), "{field}");
        assert_eq!(error.reply_conflict(), Some(ReplyConflict::Unknown));
    }
}

#[tokio::test]
async fn malformed_admissions_never_authorize_a_new_send() {
    let server = super::support::constant(|| Reply::json(202, "{")).await;
    let malformed = send(&server, &keyed()).await.unwrap_err();
    assert!(malformed.is_invalid_reply_receipt());
    assert!(!malformed.is_not_sent() && !malformed.is_reissuable_reply());
    let accepted: serde_json::Value = serde_json::from_str(ACCEPTED).unwrap();
    for (status, field, value) in [
        (200, "success", serde_json::json!(true)),
        (201, "success", serde_json::json!(true)),
        (202, "success", serde_json::json!(false)),
        (202, "delivery", serde_json::json!("handoff_completed")),
        (202, "delivery", serde_json::json!(" Queued ")),
        (202, "requestId", serde_json::json!("")),
        (202, "requestId", serde_json::json!(" reply-123 ")),
        (202, "requestId", serde_json::json!("a/b")),
        (202, "requestId", serde_json::json!("..")),
        (202, "requestId", serde_json::json!("x".repeat(161))),
        (202, "room", serde_json::json!("another-room")),
        (202, "type", serde_json::json!("image")),
    ] {
        let mut bad = accepted.clone();
        bad[field] = value;
        let server = super::support::constant(move || Reply::json(status, bad.to_string())).await;
        let error = send(&server, &keyed()).await.unwrap_err();
        assert!(error.is_invalid_reply_receipt(), "{field}: {error}");
        assert!(!error.is_not_sent() && !error.is_reissuable_reply() && !error.is_permanent());
        assert_eq!(server.attempts(), 1);
    }
    for field in ["room", "type", "success", "delivery", "requestId"] {
        let mut bad = accepted.clone();
        bad.as_object_mut().unwrap().remove(field);
        let server = super::support::constant(move || Reply::json(202, bad.to_string())).await;
        let error = send(&server, &keyed()).await.unwrap_err();
        assert!(error.is_invalid_reply_receipt(), "{field}: {error}");
        assert!(!error.is_not_sent() && !error.is_reissuable_reply());
    }
}

#[tokio::test]
async fn duplicate_receipt_is_still_only_admission_and_uses_the_original_status_id() {
    let server = serve_protected(|turn| async move {
        if turn.attempt == 1 {
            let mut body: serde_json::Value = serde_json::from_str(ACCEPTED).unwrap();
            body["duplicate"] = true.into();
            Reply::json(202, body.to_string())
        } else {
            assert_eq!(turn.request.target, "/reply-status/reply-123");
            Reply::json(200, r#"{"requestId":"reply-123","state":"preparing"}"#)
        }
    })
    .await;
    let client = server.client();
    let receipt = client
        .send_message("room-a", "hello", &keyed())
        .await
        .unwrap();
    assert!(receipt.duplicate());
    let status = client.get_reply_status(receipt.request_id()).await.unwrap();
    assert_eq!(status.state, crate::ReplyState::Preparing);
}
