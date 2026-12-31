use std::assert_matches;
use std::time::{Duration, Instant};

use http::header::{LOCATION, RETRY_AFTER};

use super::queries::media_request;
use super::support::{ACCEPTED, Reply, Server, Turn, constant, serve, serve_protected};
use crate::error::{Error, ErrorKind, HttpError, TransportError, chain_text};
use crate::types::TextOptions;

const LIMIT: usize = 16 << 20;
const STATUS: &str = r#"{"requestId":"r1","state":"queued","updatedAtEpochMs":1}"#;

fn keyed() -> TextOptions {
    TextOptions::new()
        .with_client_request_id(crate::ClientRequestId::new("limit-test").expect("valid client id"))
}

async fn status_of(server: &Server) -> Result<(), Error> {
    server.client().get_reply_status("r1").await.map(drop)
}

async fn reply_of(server: &Server) -> Result<(), Error> {
    server
        .client()
        .send_message("room-a", "hello", &keyed())
        .await
        .map(drop)
}

fn oversized_detail() -> Reply {
    Reply::json(200, format!(r#"{{"detail":"{}"#, "x".repeat(32 << 20)))
}

fn has_transport_cause(error: &Error, expected: &ErrorKind) -> bool {
    matches!(
        (
            error
                .transport_error()
                .and_then(TransportError::cause)
                .map(Error::kind),
            expected
        ),
        (
            Some(ErrorKind::UnexpectedResponseBytes),
            ErrorKind::UnexpectedResponseBytes
        ) | (
            Some(ErrorKind::ResponseDrainTimeout),
            ErrorKind::ResponseDrainTimeout
        )
    )
}

#[tokio::test]
async fn oversized_first_value_is_rejected_without_retry() {
    let get = serve_protected(|_| async { oversized_detail() }).await;
    let error = status_of(&get).await.expect_err("too large");
    assert!(
        error.is_response_too_large() && !error.is_retryable(),
        "{error}"
    );
    let post = serve_protected(|_| async { oversized_detail() }).await;
    let error = reply_of(&post).await.expect_err("too large");
    assert!(
        error.is_response_too_large() && error.is_transport(),
        "{error}"
    );
    assert!(!error.is_retryable(), "{error}");
    assert_eq!(post.attempts(), 1);
}

fn member_body(size: usize, trailer: usize) -> String {
    let prefix = r#"{"chatId":1,"members":[{"userId":1,"nickname":""#;
    let suffix = r#""}],"totalCount":1}"#;
    let fill = size - prefix.len() - suffix.len();
    let units = "가🙂".repeat(fill / 7);
    let tail = "a".repeat(fill % 7);
    format!("{prefix}{units}{tail}{suffix}{}", " ".repeat(trailer))
}

#[tokio::test]
async fn typed_response_limit_counts_value_and_trailer_bytes() {
    let cases = [
        (LIMIT - 1, 0, true),
        (LIMIT, 0, true),
        (LIMIT + 1, 0, false),
        (LIMIT - 1, 1, true),
        (LIMIT, 1, false),
    ];
    for (size, trailer, accepted) in cases {
        let body = member_body(size, trailer);
        assert_eq!(body.len(), size + trailer);
        let server = constant(move || Reply::json(200, body.clone())).await;
        let outcome = server.client().get_members(1).await;
        match outcome {
            Ok(members) => {
                assert!(accepted, "{size}+{trailer} accepted");
                let nickname = members.members[0].nickname.clone().unwrap_or_default();
                assert!(nickname.starts_with("가🙂"));
            }
            Err(error) => assert!(
                !accepted && error.is_response_too_large(),
                "{size}+{trailer}: {error}"
            ),
        }
    }
}

#[tokio::test]
async fn exact_limit_body_with_non_whitespace_trailer_is_unexpected_bytes() {
    let body = format!("{}{}", member_body(LIMIT, 0), "x");
    let server = constant(move || Reply::json(200, body.clone())).await;
    let error = server
        .client()
        .get_members(1)
        .await
        .expect_err("non-whitespace trailer");
    assert!(
        has_transport_cause(&error, &ErrorKind::UnexpectedResponseBytes)
            && error.is_transport()
            && !error.is_retryable(),
        "{error}"
    );
}

#[tokio::test]
async fn oversized_unknown_member_is_bounded() {
    let server = serve_protected(|_| async {
        let zeros = "0,".repeat((LIMIT / 2) + 1);
        Reply::json(200, format!(r#"{{"detail":null,"unknown":[{zeros}0]}}"#))
    })
    .await;
    let error = status_of(&server).await.expect_err("too large");
    assert!(error.is_response_too_large(), "{error}");
}

#[tokio::test]
async fn trailer_must_be_bounded_whitespace() {
    let excess =
        serve_protected(|_| async { Reply::json(200, format!("{STATUS}{}", " ".repeat(513))) })
            .await;
    let error = status_of(&excess).await.expect_err("excess trailer");
    assert!(
        error.is_response_too_large() && error.is_transport() && !error.is_retryable(),
        "{error}"
    );
    let second = serve_protected(|_| async {
        Reply::json(200, format!(r#"{STATUS} {{"unexpected":true}}"#))
    })
    .await;
    let error = status_of(&second).await.expect_err("second value");
    assert!(
        has_transport_cause(&error, &ErrorKind::UnexpectedResponseBytes)
            && error.is_transport()
            && !error.is_retryable(),
        "{error}"
    );
    let newlines =
        serve_protected(|_| async { Reply::json(200, format!("{STATUS}{}", "\n".repeat(64))) })
            .await;
    status_of(&newlines).await.expect("whitespace trailer");
}

#[tokio::test]
async fn unexpected_response_bytes_is_not_retryable_for_idempotent_calls() {
    let get = serve_protected(|_| async { Reply::json(200, format!("{STATUS} trailing")) }).await;
    let error = status_of(&get).await.expect_err("trailing get bytes");
    assert!(
        has_transport_cause(&error, &ErrorKind::UnexpectedResponseBytes)
            && error.is_transport()
            && !error.is_retryable(),
        "{error}"
    );
    assert!(
        error
            .transport_error()
            .is_some_and(TransportError::idempotent)
    );
    let post =
        serve_protected(|_| async { Reply::json(202, format!("{ACCEPTED} trailing")) }).await;
    let error = reply_of(&post).await.expect_err("trailing post bytes");
    assert!(
        has_transport_cause(&error, &ErrorKind::UnexpectedResponseBytes)
            && error.is_transport()
            && !error.is_retryable(),
        "{error}"
    );
    assert!(
        error
            .transport_error()
            .is_some_and(TransportError::idempotent)
    );
}

#[tokio::test]
async fn delayed_fin_within_drain_budget_succeeds_over_http1() {
    let server = serve_protected(|_| async { Reply::json(200, STATUS).delayed_fin() }).await;
    status_of(&server).await.expect("delayed fin succeeds");
}

#[tokio::test]
async fn stalled_trailer_drain_is_time_bounded() {
    let server = serve_protected(|_| async { Reply::json(200, STATUS).stalled() }).await;
    let started = Instant::now();
    let error = status_of(&server).await.expect_err("drain timeout");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        has_transport_cause(&error, &ErrorKind::ResponseDrainTimeout) && error.is_transport(),
        "{error}"
    );
}

#[tokio::test]
async fn reply_decode_failures_are_transport_errors() {
    let partial = serve_protected(|_| async { Reply::json(202, r#"{"requestId":"#) }).await;
    let failing = serve_protected(|_| async { Reply::json(202, ACCEPTED).failing() }).await;
    for server in [partial, failing] {
        let error = server
            .client()
            .send_message("room-a", "hello", &TextOptions::default())
            .await
            .expect_err("decode failure");
        let transport = error.transport_error().expect("transport error");
        assert_eq!((transport.op(), transport.url()), ("post", "/reply"));
    }
}

#[tokio::test]
async fn interrupted_query_and_media_bodies_are_retryable_transport_errors() {
    let status =
        serve_protected(|_| async { Reply::json(200, r#"{"requestId":"#).failing() }).await;
    let media = serve_protected(|_| async { super::support::media_reply("a").failing() }).await;
    let fetched = media
        .client()
        .fetch_media_chunk(&media_request("message-1"))
        .await
        .map(drop);
    let errors =
        [status_of(&status).await, fetched].map(|outcome| outcome.expect_err("interrupted"));
    for error in errors {
        let idempotent = error.transport_error().map(TransportError::idempotent);
        assert!(idempotent == Some(true) && error.is_retryable(), "{error}");
    }
}

#[tokio::test]
async fn media_read_is_bounded_by_the_requested_chunk_and_rejects_json_success() {
    let large = constant(|| super::support::media_reply(vec![0; 512 * 1024 + 1])).await;
    let request = media_request("message-1");
    let error = large
        .client()
        .fetch_media_chunk(&request)
        .await
        .expect_err("too large");
    assert_matches!(
        error.kind(),
        ErrorKind::ResponseTooLarge {
            limit: Some(524_288)
        },
    );
    let json = constant(|| Reply::json(200, "{}")).await;
    let error = json
        .client()
        .fetch_media_chunk(&request)
        .await
        .expect_err("not binary");
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn malformed_query_bodies_stay_permanent() {
    let server = serve_protected(|_| async { Reply::json(200, r#"{"requestId":1}"#) }).await;
    let error = status_of(&server).await.expect_err("malformed");
    assert!(!error.is_transport() && !error.is_retryable(), "{error}");
}

#[tokio::test]
async fn signed_post_is_not_replayed_across_a_redirect() {
    let attacker = serve(|_| async { Reply::json(200, ACCEPTED) }).await;
    let location = format!("{}/reply", attacker.url());
    let origin = constant(move || Reply::text(307, "").header(LOCATION, &location)).await;
    let error = origin
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("redirect refused");
    assert!(error.is_transport(), "{error}");
    assert_eq!(attacker.requests().len(), 0);
}

#[tokio::test]
async fn a_refused_redirect_does_not_echo_credentials() {
    let attacker = serve(|_| async { Reply::json(200, ACCEPTED) }).await;
    let target = attacker.url();
    let location = format!("{}/reply", target.replacen("://", "://user:hunter2@", 1));
    let origin = constant(move || Reply::text(307, "").header(LOCATION, &location)).await;
    let error = origin
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("redirect refused");
    let text = chain_text(&error);
    assert!(
        !text.contains("hunter2") && text.contains(&format!("to {target:?}")),
        "{text}"
    );
}

#[tokio::test]
async fn a_non_ascii_redirect_is_refused_with_its_origin() {
    let attacker = serve(|_| async { Reply::json(200, ACCEPTED) }).await;
    let target = attacker.url();
    let location = format!("{target}/r\u{e9}ply");
    let origin = constant(move || Reply::text(307, "").header(LOCATION, &location)).await;
    let error = origin
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("redirect refused");
    assert!(
        error.is_transport() && error.http_error().is_none(),
        "{error}"
    );
    assert!(
        chain_text(&error).contains(&format!("to {target:?}")),
        "{error}"
    );
    assert_eq!(attacker.requests().len(), 0);
}

#[tokio::test]
async fn a_scheme_relative_redirect_names_the_target_origin() {
    let attacker = serve(|_| async { Reply::json(200, ACCEPTED) }).await;
    let target = attacker.url();
    let location = format!("{}/reply", target.trim_start_matches("http:"));
    let origin = constant(move || Reply::text(307, "").header(LOCATION, &location)).await;
    let error = origin
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("redirect refused");
    assert!(error.is_transport(), "{error}");
    assert!(
        chain_text(&error).contains(&format!("to {target:?}")),
        "{error}"
    );
}

#[tokio::test]
async fn ping_drains_a_large_ready_body() {
    let server = serve(|_| async { Reply::text(200, vec![b'x'; LIMIT]) }).await;
    server.client().ping().await.expect("ready");
}

#[tokio::test]
async fn reply_status_cannot_confirm_a_different_request() {
    for returned in ["another-reply", "", " wanted-reply "] {
        let body = format!(
            r#"{{"requestId":"{returned}","state":"handoff_completed","updatedAtEpochMs":1711600000000}}"#
        );
        let server = constant(move || Reply::json(200, body.clone())).await;
        let error = server
            .client()
            .get_reply_status(" wanted-reply ")
            .await
            .expect_err("mismatch");
        assert!(error.is_transport() && error.is_permanent(), "{error}");
        assert!(!error.is_retryable() && !error.is_not_sent(), "{error}");
        assert!(
            error
                .transport_error()
                .is_some_and(TransportError::idempotent)
        );
        let protected = server.protected();
        assert_eq!(protected.len(), 1);
        assert_eq!(protected[0].target, "/reply-status/wanted-reply");
    }
}

#[tokio::test]
async fn reply_status_keeps_unrecognized_state() {
    let server = serve_protected(|_| async {
        Reply::json(
            200,
            r#"{"requestId":"wanted-reply","state":"future_state","updatedAtEpochMs":1}"#,
        )
    })
    .await;
    let snapshot = server
        .client()
        .get_reply_status("wanted-reply")
        .await
        .expect("snapshot");
    assert_eq!(
        (snapshot.request_id.as_str(), snapshot.state.as_str()),
        ("wanted-reply", "future_state")
    );
}

#[tokio::test]
async fn reply_status_http_errors_keep_classification() {
    for status in [401_u16, 403, 503] {
        let server = serve_protected(move |_| async move { Reply::json(status, "{}") }).await;
        let error = server
            .client()
            .get_reply_status("wanted-reply")
            .await
            .expect_err("status");
        assert!(!error.is_transport() && !error.is_not_sent(), "{error}");
        assert_eq!(error.is_retryable(), status == 503, "{error}");
        assert_eq!(error.is_permanent(), status < 500, "{error}");
    }
}

async fn conflict(body: String) -> Error {
    let server = constant(move || Reply::json(409, body.clone())).await;
    server
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("conflict")
}

#[tokio::test]
async fn error_code_is_read_before_truncation_and_redaction() {
    let raw = r#"{"message":"request failed","code":"CLIENT_REQUEST_ID_FAILED"}"#;
    let error = conflict(raw.to_owned()).await;
    assert_eq!(error.http_error_code(), Some("CLIENT_REQUEST_ID_FAILED"));
    assert_eq!(error.http_error().map(HttpError::body), Some(raw));
    let long = format!(
        r#"{{"message":"{}","code":"CLIENT_REQUEST_ID_OUTCOME_UNKNOWN"}}"#,
        "x".repeat(640)
    );
    let error = conflict(long).await;
    assert_eq!(
        error.http_error_code(),
        Some("CLIENT_REQUEST_ID_OUTCOME_UNKNOWN")
    );
    assert!(
        error
            .http_error()
            .is_some_and(|failure| failure.body().len() <= 512)
    );
    let secret = r#"{"message":"Authorization: private-value","code":"CLIENT_REQUEST_ID_FAILED"}"#;
    let error = conflict(secret.to_owned()).await;
    assert_eq!(error.http_error_code(), Some("CLIENT_REQUEST_ID_FAILED"));
    assert!(!chain_text(&error).contains("private-value"), "{error}");
}

#[tokio::test]
async fn error_code_requires_a_complete_in_budget_body() {
    let document = r#"{"code":"CLIENT_REQUEST_ID_FAILED"}"#;
    for (size, complete) in [(65_535, true), (65_536, true), (65_537, false)] {
        let body = format!("{document}{}", " ".repeat(size - document.len()));
        let expected = complete.then_some("CLIENT_REQUEST_ID_FAILED");
        assert_eq!(conflict(body).await.http_error_code(), expected, "{size}");
    }
    let server = serve_protected(|_| async {
        Reply::json(409, r#"{"code":"CLIENT_REQUEST_ID_FAILED"}"#).failing()
    })
    .await;
    let error = server
        .client()
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("conflict");
    assert_eq!(error.http_error_code(), None);
    assert_eq!(
        error.http_error().map(HttpError::status),
        Some(409),
        "{error}"
    );
    assert!(!error.is_retryable(), "{error}");
}

#[tokio::test]
async fn retry_after_header_is_kept_on_the_error() {
    let server = serve_protected(|turn: Turn| async move {
        assert!(turn.attempt > 0);
        Reply::text(429, "rate limited").header(RETRY_AFTER, "3")
    })
    .await;
    let error = server.client().get_rooms().await.expect_err("rate limited");
    assert_eq!(
        error.http_error().and_then(HttpError::retry_after),
        Some(Duration::from_secs(3))
    );
}
