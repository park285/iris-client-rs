use std::time::Duration;

use bytes::Bytes;
use http::{HeaderValue, Request, StatusCode, header};
use http_body_util::Full;

use super::super::SignatureVersionDiagnostics;
use super::{
    Fixture, TOKEN, VALID_BODY, VALID_ID, body_with_message_id, client_request, now_ms,
    server_request, signed, signed_at, with_header,
};
use crate::hmac::{
    EMPTY_BODY_SHA256_HEX, IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE,
    IRIS_SIGNATURE_VERSION, IRIS_TIMESTAMP,
};
use crate::webhooksign::sign_with;

#[tokio::test]
async fn signature_v3_binds_authority_and_single_version() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture
            .status(signed(VALID_BODY, VALID_ID, "nonce-v3-valid"))
            .await,
        StatusCode::OK
    );
    let moved = with_header(
        signed(VALID_BODY, VALID_ID, "nonce-v3-mutated"),
        &header::HOST,
        "other.example",
    );
    assert_eq!(fixture.status(moved).await, StatusCode::UNAUTHORIZED);
    let mut http1_moved = client_request(VALID_BODY, VALID_ID);
    sign_with(
        &mut http1_moved,
        TOKEN,
        &now_ms().to_string(),
        "http1-moved",
    )
    .expect("sign");
    let (mut parts, body) = http1_moved.into_parts();
    parts.version = http::Version::HTTP_11;
    parts
        .headers
        .insert(header::HOST, HeaderValue::from_static("other.example"));
    assert_eq!(
        fixture
            .status(Request::from_parts(parts, Full::new(body)))
            .await,
        StatusCode::UNAUTHORIZED
    );
    let mut ambiguous = signed(VALID_BODY, VALID_ID, "nonce-ambiguous");
    ambiguous
        .headers_mut()
        .append(IRIS_SIGNATURE_VERSION, HeaderValue::from_static("v3"));
    assert_eq!(fixture.status(ambiguous).await, StatusCode::UNAUTHORIZED);
}

const fn diagnostics(
    v3_validated: u64,
    unknown_rejected: u64,
    malformed_rejected: u64,
) -> SignatureVersionDiagnostics {
    SignatureVersionDiagnostics {
        v3_validated,
        unknown_rejected,
        malformed_rejected,
    }
}

fn with_version(nonce: &str, version: &str) -> Request<Full<Bytes>> {
    with_header(
        signed(VALID_BODY, VALID_ID, nonce),
        &IRIS_SIGNATURE_VERSION,
        version,
    )
}

#[tokio::test]
async fn signature_version_diagnostics_count_fixed_classes() {
    let mut doubled = signed(VALID_BODY, VALID_ID, "nonce-multiple");
    doubled
        .headers_mut()
        .append(IRIS_SIGNATURE_VERSION, HeaderValue::from_static("v3"));
    let cases = [
        (
            with_version("nonce-v2", "v2"),
            StatusCode::UNAUTHORIZED,
            diagnostics(0, 1, 0),
        ),
        (
            signed(VALID_BODY, VALID_ID, "nonce-v3"),
            StatusCode::OK,
            diagnostics(1, 0, 0),
        ),
        (
            with_version("nonce-v99", "v99"),
            StatusCode::UNAUTHORIZED,
            diagnostics(0, 1, 0),
        ),
        (
            with_version("nonce-space", " v2"),
            StatusCode::UNAUTHORIZED,
            diagnostics(0, 0, 1),
        ),
        (doubled, StatusCode::UNAUTHORIZED, diagnostics(0, 0, 1)),
    ];
    for (request, status, expected) in cases {
        let fixture = Fixture::new();
        assert_eq!(fixture.status(request).await, status);
        assert_eq!(fixture.handler.signature_version_diagnostics(), expected);
    }
}

#[tokio::test]
async fn header_count_and_unrelated_duplicates_do_not_change_signature_rules() {
    for extra in [0, 23, 24, 25, 64] {
        let request = || {
            let mut request = signed(VALID_BODY, VALID_ID, "same");
            for i in 0..extra {
                let name = http::HeaderName::from_bytes(format!("x-other-{i}").as_bytes()).unwrap();
                request
                    .headers_mut()
                    .insert(name, HeaderValue::from_static("other"));
            }
            request
        };
        let fixture = Fixture::new();
        for name in [
            IRIS_SIGNATURE,
            IRIS_TIMESTAMP,
            IRIS_NONCE,
            IRIS_BODY_SHA256,
            IRIS_MESSAGE_ID,
        ] {
            let mut duplicate = request();
            let value = duplicate.headers()[&name].clone();
            duplicate.headers_mut().append(name, value);
            assert_eq!(fixture.status(duplicate).await, StatusCode::UNAUTHORIZED);
        }
        let mut unknown = with_header(request(), &IRIS_SIGNATURE_VERSION, "v9");
        unknown
            .headers_mut()
            .append(IRIS_MESSAGE_ID, HeaderValue::from_static(VALID_ID));
        assert_eq!(fixture.status(unknown).await, StatusCode::UNAUTHORIZED);
        let mut partial = request();
        partial.headers_mut().remove(IRIS_SIGNATURE_VERSION);
        assert_eq!(fixture.status(partial).await, StatusCode::UNAUTHORIZED);
        let mut accepted = request();
        for _ in 0..2 {
            accepted
                .headers_mut()
                .append("x-repeat", HeaderValue::from_static("unrelated"));
        }
        assert_eq!(fixture.status(accepted).await, StatusCode::OK);
        assert_eq!(
            fixture.handler.signature_version_diagnostics(),
            diagnostics(1, 1, 1)
        );
    }
}

#[tokio::test]
async fn padded_signature_and_long_nonce_preserve_the_full_replay_key() {
    let fixture = Fixture::new();
    let timestamp = now_ms();
    for len in [62, 63, 64, 512] {
        for suffix in ['a', 'b'] {
            let nonce = format!("{}{suffix}", "n".repeat(len - 1));
            let mut request = signed_at(VALID_BODY, VALID_ID, &nonce, timestamp);
            let signature = request.headers()[&IRIS_SIGNATURE]
                .to_str()
                .expect("signature");
            let padded =
                HeaderValue::from_bytes(format!("\u{2003}{signature}\t").as_bytes()).unwrap();
            request.headers_mut().insert(IRIS_SIGNATURE, padded);
            assert_eq!(fixture.status(request).await, StatusCode::OK);
            assert_eq!(
                fixture.valid_status_at(&nonce, timestamp).await,
                StatusCode::UNAUTHORIZED
            );
            let key = format!("POST\n/webhook/iris\n{timestamp}\n{nonce}");
            assert!(fixture.nonces.lock().unwrap().contains_key(&key));
        }
    }
}

#[test]
fn signature_version_diagnostics_serialize_in_camel_case() {
    let json = serde_json::to_string(&diagnostics(1, 2, 3)).expect("encode");
    assert_eq!(
        json,
        r#"{"v3Validated":1,"unknownRejected":2,"malformedRejected":3}"#
    );
}

#[tokio::test]
async fn reordered_query_uses_the_same_canonical_nonce_key() {
    let fixture = Fixture::new();
    let timestamp = now_ms().to_string();
    for (query, status) in [
        ("z=%2b&b=2&b=1", StatusCode::OK),
        ("b=1&b=2&z=+", StatusCode::UNAUTHORIZED),
    ] {
        let mut request = client_request(VALID_BODY, VALID_ID);
        *request.uri_mut() = format!("http://bot.test/webhook/iris?{query}")
            .parse()
            .expect("uri");
        sign_with(&mut request, TOKEN, &timestamp, "same").expect("sign");
        assert_eq!(fixture.status(server_request(request)).await, status);
    }
    let nonces = fixture.nonces.lock().expect("nonces");
    assert_eq!(nonces.len(), 1);
    let key = format!("POST\n/webhook/iris?b=1&b=2&z=%2B\n{timestamp}\nsame");
    assert!(nonces.contains_key(&key));
}

#[tokio::test]
async fn replay_window_and_nonce_reuse_reject() {
    let mut fixture = Fixture::new();
    fixture.handler_mut().replay_window = Duration::from_mins(1);
    let minute: i64 = 60_000;
    let expired = fixture
        .valid_status_at("expired", now_ms() - 10 * minute)
        .await;
    assert_eq!(expired, StatusCode::UNAUTHORIZED);
    let near_future = fixture
        .valid_status_at("future-ok", now_ms() + minute / 2)
        .await;
    assert_eq!(near_future, StatusCode::OK);
    let far_future = fixture
        .valid_status_at("future-bad", now_ms() + 10 * minute)
        .await;
    assert_eq!(far_future, StatusCode::UNAUTHORIZED);
    let timestamp = now_ms();
    assert_eq!(
        fixture.valid_status_at("reuse", timestamp).await,
        StatusCode::OK
    );
    assert_eq!(
        fixture.valid_status_at("reuse", timestamp).await,
        StatusCode::UNAUTHORIZED
    );
    let nonces = fixture.nonces.lock().expect("nonces");
    assert_eq!(nonces.len(), 2);
    assert!(nonces.values().all(|ttl| *ttl == Duration::from_mins(2)));
    assert_eq!(fixture.counters.counts().unauthorized, 3);
}

#[tokio::test]
async fn rejected_body_reserves_nonce_but_rejected_signature_does_not() {
    for body in [r#"{"room":"#, r#"{"text":"hello","userId":"user"}"#] {
        let fixture = Fixture::new();
        let timestamp = now_ms();
        assert_eq!(
            fixture
                .status(signed_at(body, VALID_ID, "rejected-body", timestamp))
                .await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            fixture
                .status(signed_at(body, VALID_ID, "rejected-body", timestamp))
                .await,
            StatusCode::UNAUTHORIZED
        );
    }
    let fixture = Fixture::new();
    let body = body_with_message_id("body-message-id");
    let timestamp = now_ms();
    let mutated = with_header(
        signed_at(&body, "body-message-id", "identity", timestamp),
        &IRIS_MESSAGE_ID,
        "mutated-message-id",
    );
    assert_eq!(fixture.status(mutated).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fixture
            .status(signed_at(&body, "body-message-id", "identity", timestamp))
            .await,
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .status(signed_at(&body, "body-message-id", "identity", timestamp))
            .await,
        StatusCode::UNAUTHORIZED
    );
}

type SignatureMutation = fn(&str) -> String;

fn flip_first(signature: &str) -> String {
    let first = if signature.starts_with('0') { '1' } else { '0' };
    format!("{first}{}", &signature[1..])
}

fn flip_last(signature: &str) -> String {
    let last = if signature.ends_with('0') { '1' } else { '0' };
    format!("{}{last}", &signature[..63])
}

#[tokio::test]
async fn bad_signatures_do_not_burn_the_nonce() {
    let mutations: [SignatureMutation; 4] = [
        flip_first,
        flip_last,
        |signature| signature[..63].to_owned(),
        |signature| format!("{signature}0"),
    ];
    for mutate in mutations {
        let fixture = Fixture::new();
        let timestamp = now_ms();
        let forged = signed_at(VALID_BODY, VALID_ID, "nonce-bad-signature", timestamp);
        let signature = forged.headers()[&IRIS_SIGNATURE]
            .to_str()
            .expect("signature")
            .to_owned();
        let forged = with_header(forged, &IRIS_SIGNATURE, &mutate(&signature));
        assert_eq!(fixture.status(forged).await, StatusCode::UNAUTHORIZED);
        let genuine = fixture
            .valid_status_at("nonce-bad-signature", timestamp)
            .await;
        assert_eq!(genuine, StatusCode::OK);
    }
}

#[tokio::test]
async fn forged_body_hash_and_zero_signature_are_unauthorized() {
    let fixture = Fixture::new();
    let mismatch = with_header(
        signed(VALID_BODY, VALID_ID, "sha"),
        &IRIS_BODY_SHA256,
        EMPTY_BODY_SHA256_HEX,
    );
    assert_eq!(fixture.status(mismatch).await, StatusCode::UNAUTHORIZED);
    let zeros = with_header(
        signed(VALID_BODY, VALID_ID, "zeros"),
        &IRIS_SIGNATURE,
        &"0".repeat(64),
    );
    assert_eq!(fixture.status(zeros).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn token_only_and_partial_headers_are_unauthorized() {
    let fixture = Fixture::new();
    let mut token_only = server_request(client_request(VALID_BODY, VALID_ID));
    token_only.headers_mut().insert(
        "x-iris-token",
        HeaderValue::from_static("signed-webhook-secret"),
    );
    assert_eq!(fixture.status(token_only).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fixture.handler.signature_version_diagnostics(),
        diagnostics(0, 0, 0)
    );
    let mut partial = server_request(client_request(VALID_BODY, VALID_ID));
    partial
        .headers_mut()
        .insert("x-iris-nonce", HeaderValue::from_static("nonce-partial"));
    assert_eq!(fixture.status(partial).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        fixture.handler.signature_version_diagnostics(),
        diagnostics(0, 0, 1)
    );
    assert_eq!(fixture.counters.counts().unauthorized, 2);
}
