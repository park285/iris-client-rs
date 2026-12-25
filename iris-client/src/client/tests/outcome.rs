use std::time::Duration;

use bytes::Bytes;
use http::header::RETRY_AFTER;

use super::support::{ACCEPTED, Answer, Reply, Server, Turn, serve_protected};
use crate::error::{
    Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, chain_text,
};
use crate::types::{
    FileOptions, ImageOptions, ReplyAcceptedResponse, ReplyFile, ReplyMeta, TextOptions,
};

const CLIENT_REQUEST_ID: &str = "chatbotrs:log-42:reply-v1";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\npayload";

fn keyed() -> TextOptions {
    TextOptions::new().with_client_request_id(CLIENT_REQUEST_ID)
}

async fn send(server: &Server, options: &TextOptions) -> Result<ReplyAcceptedResponse, Error> {
    server
        .client()
        .send_message("room-a", "hello", options)
        .await
}

async fn first_attempt_aborts(answer: Answer) -> Server {
    serve_protected(move |turn: Turn| async move {
        if turn.attempt == 1 {
            Reply::Abort
        } else {
            answer()
        }
    })
    .await
}

fn accepted() -> Reply {
    Reply::json(200, ACCEPTED)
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
    let keyed_server = first_attempt_aborts(accepted).await;
    let error = send(&keyed_server, &keyed()).await.expect_err("aborted");
    assert!(error.is_transport() && error.is_retryable(), "{error}");
    assert_eq!(keyed_server.attempts(), 1);
    let bare_server = first_attempt_aborts(accepted).await;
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
    let server = first_attempt_aborts(accepted).await;
    let error = server
        .client()
        .send_file(
            "room-a",
            &file,
            &FileOptions::new().with_client_request_id(CLIENT_REQUEST_ID),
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
        assert_eq!(error.is_pre_handoff_client_request_id_conflict(), reissue);
        assert_eq!(server.attempts(), 1);
    }
}
