use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use http::{HeaderValue, StatusCode, header};

use super::{
    ACCEPTED, BAD_REQUEST, Behavior, DUPLICATE, ENQUEUE_FAILURE, Fixture, NonceBehavior, REQUESTED,
    TOKEN, UNAUTHORIZED, VALID_BODY, VALID_ID, client_request, get_request, now_ms, server_request,
    signed, signed_at, unsigned_request, with_header,
};
use crate::webhook::{EventPayload, MessageJson};
use crate::webhooksign::sign_with;

#[tokio::test]
async fn validation_rejects_each_transport_and_payload_fault() {
    let mut missing_type = signed(VALID_BODY, VALID_ID, "n-missing-type");
    missing_type.headers_mut().remove(header::CONTENT_TYPE);
    let text_type = with_header(
        signed(VALID_BODY, VALID_ID, "n-text"),
        &header::CONTENT_TYPE,
        "text/plain",
    );
    let attachment = format!(
        r#"{{"messageId":"a-1","text":"hello","room":"room-1","userId":"user-1","attachment":"{}"}}"#,
        "x".repeat(65_537)
    );
    let empty_text = r#"{"text":"","room":"room-1","userId":"user-1"}"#;
    let cases = [
        (get_request(), StatusCode::METHOD_NOT_ALLOWED, REQUESTED),
        (unsigned_request(), StatusCode::UNAUTHORIZED, UNAUTHORIZED),
        (missing_type, StatusCode::UNSUPPORTED_MEDIA_TYPE, REQUESTED),
        (text_type, StatusCode::UNSUPPORTED_MEDIA_TYPE, REQUESTED),
        (
            signed("{", VALID_ID, "n-json"),
            StatusCode::BAD_REQUEST,
            BAD_REQUEST,
        ),
        (
            signed(empty_text, VALID_ID, "n-payload"),
            StatusCode::BAD_REQUEST,
            BAD_REQUEST,
        ),
        (
            signed(&attachment, "a-1", "n-attachment"),
            StatusCode::BAD_REQUEST,
            BAD_REQUEST,
        ),
    ];
    for (request, status, counts) in cases {
        let fixture = Fixture::new();
        assert_eq!(fixture.status(request).await, status);
        assert_eq!(fixture.counters.counts(), counts);
        assert_eq!(fixture.admission_count(), 0);
    }
}

#[tokio::test]
async fn body_limit_rejects_oversized_payload() {
    let limited = Fixture::with(Behavior::Accept, NonceBehavior::Memory, |builder| {
        builder.max_body_bytes(8)
    });
    assert_eq!(
        limited
            .status(signed(VALID_BODY, VALID_ID, "n-large"))
            .await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(limited.counters.counts(), BAD_REQUEST);
    assert_eq!(limited.admission_count(), 0);
}

fn assert_trimmed_envelope(json: &MessageJson) {
    let texts = [
        json.user_id.as_str(),
        json.message_type.as_str(),
        json.route.as_str(),
        json.message_id.as_str(),
        json.chat_log_id.as_str(),
        json.room_type.as_str(),
        json.room_link_id.as_str(),
        json.source_account_id.as_str(),
        json.origin.as_str(),
        json.attachment.as_str(),
    ];
    let expected_texts = [
        " user-1 ",
        "1",
        "default",
        "msg-1",
        "chat-1",
        "OD",
        "room-link",
        "123456789",
        "WRITE",
        r#"{"url":"test"}"#,
    ];
    assert_eq!(texts, expected_texts);
    let numbers = (
        json.source_log_id,
        json.source_created_at_ms,
        json.raw_source_log_id,
        json.source_generation_id,
        json.thread_scope,
        json.is_mine,
    );
    let expected_numbers = (
        Some(1_000_000_000_001),
        1_700_000_000_000,
        Some(1),
        Some(1),
        Some(2),
        Some(true),
    );
    assert_eq!(numbers, expected_numbers);
    assert_eq!(json.thread_id.as_deref(), Some("123"));
}

#[tokio::test]
async fn accepted_request_builds_trimmed_message() {
    let body = r#"{"route":" default ","messageId":" msg-1 ","sourceLogId":1000000000001,"sourceCreatedAtMs":1700000000000,"rawSourceLogId":1,"sourceGenerationId":1,"sourceAccountId":" 123456789 ","text":" hello ","room":" room-1 ","sender":" tester ","userId":" user-1 ","chatLogId":" chat-1 ","roomType":" OD ","roomLinkId":" room-link ","threadId":" 123 ","threadScope":2,"type":" 1 ","isMine":true,"origin":" WRITE ","attachment":"{\"url\":\"test\"}"}"#;
    let fixture = Fixture::with(Behavior::Accept, NonceBehavior::Memory, |builder| {
        builder.token(" token ")
    });
    let mut request = client_request(body, " msg-1 ");
    request.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    sign_with(&mut request, TOKEN, &now_ms().to_string(), "accepted").expect("sign");
    assert_eq!(
        fixture.status(server_request(request)).await,
        StatusCode::OK
    );
    let admissions = fixture.admissions();
    assert_eq!(admissions.len(), 1);
    let (message, admitted_body) = &admissions[0];
    assert_eq!(admitted_body.as_ref(), body.as_bytes());
    assert_eq!(message.msg, " hello ");
    assert_eq!(message.room, " room-1 ");
    assert_eq!(message.sender.as_deref(), Some("tester"));
    assert_trimmed_envelope(&message.json);
    assert_eq!(fixture.counters.counts(), ACCEPTED);
    assert!(fixture.counters.decode_latency_nanos.load(Ordering::SeqCst) > 0);
    assert_eq!(
        fixture
            .counters
            .handler_duration_calls
            .load(Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn event_and_observer_payloads_are_preserved() {
    let payload = r#"{"previousDisplayName":"alice","currentDisplayName":"alice2","createdAtMs":1778226335000}"#;
    let cases = [
        format!(
            r#"{{"messageId":"msg-event-1","text":"{{\"type\":\"member_nickname_updated\"}}","room":"room-a","sender":"iris-system","userId":"0","type":"member_nickname_updated","eventPayload":{payload}}}"#
        ),
        format!(
            r#"{{"messageId":"msg-event-1","room":"room-a","sender":"iris-system","userId":"0","type":"member_nickname_updated","eventPayload":{payload}}}"#
        ),
    ];
    for body in cases {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.status(signed(&body, "msg-event-1", "event")).await,
            StatusCode::OK
        );
        let (message, _) = fixture.admissions().remove(0);
        assert_eq!(message.json.message_type, "member_nickname_updated");
        assert_eq!(
            message.json.event_payload.as_ref().map(EventPayload::get),
            Some(payload)
        );
    }
    let observer = r#"{"route":"chatbotrs-observer","messageId":"msg-observer-type-only-1","text":"","room":"room-a","sender":"iris-system","userId":"user-1","type":"0","origin":"MSG"}"#;
    let fixture = Fixture::new();
    assert_eq!(
        fixture
            .status(signed(observer, "msg-observer-type-only-1", "observer"))
            .await,
        StatusCode::OK
    );
    let (message, _) = fixture.admissions().remove(0);
    assert_eq!(
        (
            message.msg.as_str(),
            message.json.route.as_str(),
            message.json.message_type.as_str()
        ),
        ("", "chatbotrs-observer", "0")
    );
}

#[tokio::test]
async fn a_non_utf8_content_type_is_unsupported_media() {
    let fixture = Fixture::new();
    let mut request = signed(VALID_BODY, VALID_ID, "n-non-utf8-type");
    request.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_bytes(b"application/json; a=\"\xff\"; a=\"\xfe\"").expect("value"),
    );
    assert_eq!(
        fixture.status(request).await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(fixture.admission_count(), 0);
}

#[tokio::test]
async fn unsupported_media_and_malformed_body_skip_admission() {
    let fixture = Fixture::new();
    let timestamp = now_ms();
    let request = with_header(
        signed_at(VALID_BODY, VALID_ID, "n1", timestamp),
        &header::CONTENT_TYPE,
        "text/plain",
    );
    assert_eq!(
        fixture.status(request).await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(fixture.nonce_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        fixture
            .status(signed_at(VALID_BODY, VALID_ID, "n1", timestamp))
            .await,
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .status(signed("{invalid-json", "mid-early", "n2"))
            .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(fixture.admission_count(), 1);
}

#[tokio::test]
async fn unauthorized_beats_unsupported_media_without_consuming_nonce() {
    let fixture = Fixture::new();
    let mut unsigned_plain = unsigned_request();
    unsigned_plain.headers_mut().remove(header::CONTENT_TYPE);
    assert_eq!(
        fixture.status(unsigned_plain).await,
        StatusCode::UNAUTHORIZED
    );

    let mut bad_sig_plain = with_header(
        signed(VALID_BODY, VALID_ID, "n-bad-sig"),
        &header::CONTENT_TYPE,
        "text/plain",
    );
    bad_sig_plain.headers_mut().insert(
        crate::hmac::IRIS_SIGNATURE,
        HeaderValue::from_static("deadbeef"),
    );
    assert_eq!(
        fixture.status(bad_sig_plain).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(fixture.nonce_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.counters.unauthorized.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn durable_admission_outcomes_map_to_statuses_and_metrics() {
    let cases = [
        (Behavior::Accept, StatusCode::OK, ACCEPTED),
        (Behavior::Duplicate, StatusCode::OK, DUPLICATE),
        (
            Behavior::Fail,
            StatusCode::SERVICE_UNAVAILABLE,
            ENQUEUE_FAILURE,
        ),
    ];
    for (behavior, status, counts) in cases {
        let fixture = Fixture::with(behavior, NonceBehavior::Memory, |builder| builder);
        assert_eq!(
            fixture
                .status(signed(VALID_BODY, VALID_ID, "durable"))
                .await,
            status
        );
        assert_eq!(fixture.counters.counts(), counts);
        assert_eq!(fixture.admissions().len(), 1);
        assert_eq!(
            fixture
                .counters
                .handler_duration_calls
                .load(Ordering::SeqCst),
            1
        );
    }
}

#[tokio::test]
async fn closed_handler_rejects_admission() {
    let fixture = Fixture::new();
    fixture.handler.close().await;
    assert_eq!(
        fixture.status(signed(VALID_BODY, VALID_ID, "closed")).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(fixture.admission_count(), 0);
    assert_eq!(fixture.counters.counts(), ENQUEUE_FAILURE);
    assert!(fixture.nonces.lock().expect("nonces").is_empty());
    for _ in 0..1000 {
        fixture
            .handler
            .close_within(Duration::ZERO)
            .await
            .expect("drained");
    }
}

#[tokio::test]
async fn admission_timeout_returns_unavailable_and_releases_slot() {
    let fixture = Fixture::with(Behavior::Block, NonceBehavior::Memory, |builder| {
        builder.admit_timeout(Duration::from_millis(50))
    });
    let started = Instant::now();
    assert_eq!(
        fixture
            .status(signed(VALID_BODY, VALID_ID, "timeout"))
            .await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(50) && elapsed < Duration::from_millis(550),
        "{elapsed:?}"
    );
    fixture
        .handler
        .close_within(Duration::from_millis(500))
        .await
        .expect("no admission in flight");
}

#[tokio::test(start_paused = true)]
async fn disabled_external_timeouts_let_store_owned_deadlines_complete() {
    let fixture = Fixture::with(
        Behavior::Delayed(Duration::from_secs(60)),
        NonceBehavior::Delayed(Duration::from_secs(5)),
        |builder| builder.without_admit_timeout().without_nonce_timeout(),
    );
    assert_eq!(
        fixture
            .status(signed(VALID_BODY, VALID_ID, "without-timeouts"))
            .await,
        StatusCode::OK
    );
    assert_eq!(fixture.admission_count(), 1);
    assert_eq!(fixture.counters.counts(), ACCEPTED);
}

async fn wait_for_admission(fixture: &Fixture) {
    while fixture.admissions().is_empty() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn close_within_cancels_in_flight_admission_after_grace() {
    let fixture = Fixture::with(Behavior::Block, NonceBehavior::Memory, |builder| builder);
    let handler = Arc::clone(&fixture.handler);
    let request = signed(VALID_BODY, VALID_ID, "close-grace");
    let serving = tokio::spawn(async move { handler.handle(request).await });
    wait_for_admission(&fixture).await;
    assert!(fixture.handler.close_within(Duration::ZERO).await.is_err());
    assert_eq!(
        serving.await.expect("join"),
        StatusCode::SERVICE_UNAVAILABLE
    );
    fixture.handler.close().await;
}

#[tokio::test]
async fn dropped_request_releases_admission_slot() {
    let fixture = Fixture::with(Behavior::Block, NonceBehavior::Memory, |builder| builder);
    let handler = Arc::clone(&fixture.handler);
    let request = signed(VALID_BODY, VALID_ID, "dropped");
    let serving = tokio::spawn(async move { handler.handle(request).await });
    wait_for_admission(&fixture).await;
    serving.abort();
    assert!(serving.await.is_err());
    tokio::time::timeout(Duration::from_secs(1), fixture.handler.close())
        .await
        .expect("close drains after drop");
}

#[tokio::test]
async fn close_within_cancels_in_flight_nonce_check_without_timeout() {
    let fixture = Fixture::with(Behavior::Accept, NonceBehavior::Stall, |builder| {
        builder.without_nonce_timeout()
    });
    let handler = Arc::clone(&fixture.handler);
    let request = signed(VALID_BODY, VALID_ID, "stalled-nonce");
    let serving = tokio::spawn(async move { handler.handle(request).await });
    while fixture.nonce_calls.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(fixture.handler.close_within(Duration::ZERO).await.is_err());
    assert_eq!(
        serving.await.expect("join"),
        StatusCode::SERVICE_UNAVAILABLE
    );
    tokio::time::timeout(Duration::from_secs(1), fixture.handler.close())
        .await
        .expect("close drains after cancelled nonce");
}
