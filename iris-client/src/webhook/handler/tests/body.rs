use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, StatusCode};
use http_body::{Body, Frame};
use http_body_util::Full;
use serde::Deserialize;

use super::super::{
    BoxError, DEFAULT_ADMIT_TIMEOUT, DEFAULT_MAX_BODY_BYTES, DEFAULT_NONCE_TIMEOUT, Handler,
};
use super::{
    Admitted, BAD_REQUEST, Behavior, Fixture, NonceBehavior, NonceStore, Nonces, Recorder, TOKEN,
    VALID_BODY, VALID_ID, body_with_message_id, client_request, now_ms, server_request, signed,
    signed_at, with_header,
};
use crate::hmac::{IRIS_MESSAGE_ID, IRIS_SIGNATURE_VERSION};
use crate::webhook::decode_message;
use crate::webhooksign::sign_with;

#[tokio::test]
async fn concurrent_identical_envelopes_admit_once() {
    let fixture = Fixture::new();
    let timestamp = now_ms();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..16 {
        let handler = Arc::clone(&fixture.handler);
        let request = signed_at(VALID_BODY, VALID_ID, "nonce-concurrent-envelope", timestamp);
        tasks.spawn(async move { handler.handle(request).await });
    }
    let statuses = tasks.join_all().await;
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::UNAUTHORIZED)
            .count(),
        15
    );
}

struct ProbeBody {
    polls: Arc<AtomicUsize>,
    error: Option<BoxError>,
}

impl Body for ProbeBody {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        self.polls.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(self.error.take().map(Err))
    }
}

fn with_body(
    request: Request<Full<Bytes>>,
    error: Option<BoxError>,
) -> (Request<ProbeBody>, Arc<AtomicUsize>) {
    let polls = Arc::new(AtomicUsize::new(0));
    let (parts, _) = request.into_parts();
    let body = ProbeBody {
        polls: Arc::clone(&polls),
        error,
    };
    (Request::from_parts(parts, body), polls)
}

#[tokio::test]
async fn header_rejection_never_reads_the_body() {
    let request = with_header(
        signed(VALID_BODY, VALID_ID, "nonce-media-body"),
        &http::header::CONTENT_TYPE,
        "text/plain",
    );
    let (request, polls) = with_body(request, None);
    assert_eq!(
        Fixture::new().handler.handle(request).await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    let mut missing_id = signed(VALID_BODY, VALID_ID, "nonce-message-id-body");
    missing_id.headers_mut().remove(IRIS_MESSAGE_ID);
    let requests = [
        signed_at(
            VALID_BODY,
            VALID_ID,
            "nonce-expired-body",
            now_ms() - 3_600_000,
        ),
        with_header(
            signed(VALID_BODY, VALID_ID, "nonce-version-body"),
            &IRIS_SIGNATURE_VERSION,
            "v9",
        ),
        with_header(
            signed(VALID_BODY, VALID_ID, "nonce-signature-body"),
            &crate::hmac::IRIS_SIGNATURE,
            "deadbeef",
        ),
        missing_id,
    ];
    for request in requests {
        let fixture = Fixture::new();
        let (request, polls) = with_body(request, None);
        assert_eq!(
            fixture.handler.handle(request).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(polls.load(Ordering::SeqCst), 0);
    }
}

#[derive(Debug)]
struct Wrapped(BoxError);

impl std::fmt::Display for Wrapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "read body: {}", self.0)
    }
}

impl std::error::Error for Wrapped {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

#[tokio::test]
async fn body_read_failures_reject_before_nonce_and_admission() {
    let elapsed = || async {
        tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
            .await
            .expect_err("elapsed")
    };
    let timed_out = || -> BoxError { Box::new(std::io::Error::from(std::io::ErrorKind::TimedOut)) };
    let cases: [(BoxError, StatusCode); 5] = [
        (Box::new(elapsed().await), StatusCode::REQUEST_TIMEOUT),
        (
            Box::new(Wrapped(Box::new(elapsed().await))),
            StatusCode::REQUEST_TIMEOUT,
        ),
        (Box::new(Wrapped(timed_out())), StatusCode::REQUEST_TIMEOUT),
        (
            Box::new(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)),
            StatusCode::BAD_REQUEST,
        ),
        ("context canceled".into(), StatusCode::BAD_REQUEST),
    ];
    for (error, status) in cases {
        let fixture = Fixture::new();
        let (request, _) = with_body(signed(VALID_BODY, VALID_ID, "body-error"), Some(error));
        assert_eq!(fixture.handler.handle(request).await, status);
        assert_eq!(fixture.admission_count(), 0);
        assert_eq!(fixture.nonce_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.counters.counts(), BAD_REQUEST);
    }
}

async fn h3_handshake_timeout() -> iris_h3::Error {
    let key = rcgen::KeyPair::generate().expect("CA key");
    let mut params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned()]).expect("CA params");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    let certificate = params.self_signed(&key).expect("certificate").pem();
    let roots = iris_h3::parse_trust_anchors(certificate.as_bytes()).expect("trust anchors");
    let config = iris_h3::client_config(&roots, iris_h3::QuicSettings::STACK).expect("config");
    let silent = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).expect("peer");
    let address = silent.local_addr().expect("address");
    iris_h3::connect(
        &config,
        &[address],
        "localhost",
        Some(Duration::from_millis(20)),
    )
    .await
    .expect_err("silent peer times out")
}

#[tokio::test]
async fn h3_body_read_timeouts_answer_request_timeout() {
    let timed_out = h3_handshake_timeout().await;
    assert_eq!(timed_out.kind(), iris_h3::Kind::TimedOut);
    let fixture = Fixture::new();
    let (request, _) = with_body(
        signed(VALID_BODY, VALID_ID, "h3-timeout"),
        Some(Box::new(timed_out)),
    );
    assert_eq!(
        fixture.handler.handle(request).await,
        StatusCode::REQUEST_TIMEOUT
    );
}

#[tokio::test]
async fn message_identity_must_match_between_header_and_body() {
    let over_limit = "a".repeat(257);
    for header_id in [over_limit.as_str(), "message id@invalid"] {
        let fixture = Fixture::new();
        let mut request = client_request(VALID_BODY, VALID_ID);
        sign_with(&mut request, TOKEN, &now_ms().to_string(), "identity").expect("sign");
        let request = with_header(server_request(request), &IRIS_MESSAGE_ID, header_id);
        assert_eq!(fixture.status(request).await, StatusCode::UNAUTHORIZED);
        assert_eq!(fixture.admission_count(), 0);
    }
    let fixture = Fixture::new();
    let padded = r#"{"messageId":" message-1 ","text":"hello","room":"room-1","userId":"user-1"}"#;
    assert_eq!(
        fixture
            .status(signed(padded, " message-1 ", "padded"))
            .await,
        StatusCode::OK
    );
    assert_eq!(fixture.admissions()[0].0.json.message_id, "message-1");
    for id in [
        "a".repeat(256),
        "kakao-log-g1-1000000000001-alerts/main".to_owned(),
    ] {
        let fixture = Fixture::new();
        assert_eq!(
            fixture
                .status(signed(&body_with_message_id(&id), &id, "boundary"))
                .await,
            StatusCode::OK
        );
        assert_eq!(fixture.admissions()[0].0.json.message_id, id);
    }
}

#[tokio::test]
async fn body_message_id_must_match_header() {
    let mismatched = [
        (body_with_message_id("body-message-id"), "header-message-id"),
        (
            r#"{"text":"hello","room":"room-1","sender":"tester","userId":"user-1"}"#.to_owned(),
            " message-v2 ",
        ),
        (
            r#"{"text":"hi","room":"room-1","userId":"user-1","messageId":"canonical-from-body"}"#
                .to_owned(),
            "spoofed-header-id",
        ),
    ];
    for (body, header_id) in mismatched {
        let fixture = Fixture::new();
        assert_eq!(
            fixture.status(signed(&body, header_id, "mismatch")).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(fixture.admission_count(), 0);
    }
}

#[tokio::test]
async fn event_payload_cap_is_enforced_inside_the_body_limit() {
    let fixture = Fixture::new();
    let oversized = format!(
        r#"{{"messageId":"evt-1","room":"room-1","userId":"user-1","type":"event","eventPayload":{{"blob":"{}"}}}}"#,
        "a".repeat((256 << 10) + 1)
    );
    assert_eq!(
        fixture
            .status(signed(&oversized, "evt-1", "evt-large"))
            .await,
        StatusCode::BAD_REQUEST
    );
    let within = r#"{"messageId":"evt-ok","room":"room-1","userId":"user-1","type":"event","eventPayload":{"k":"v"}}"#;
    assert_eq!(
        fixture.status(signed(within, "evt-ok", "evt-ok")).await,
        StatusCode::OK
    );
    assert_eq!(fixture.admissions().len(), 1);
}

#[tokio::test]
async fn nonce_store_failures_return_unavailable_without_unauthorized() {
    let failing = Fixture::with(Behavior::Accept, NonceBehavior::Fail, |builder| builder);
    assert_eq!(
        failing
            .status(signed(VALID_BODY, VALID_ID, "nonce-store-error"))
            .await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(failing.nonce_calls.load(Ordering::SeqCst), 1);
    assert_eq!(failing.counters.counts().unauthorized, 0);
    assert_eq!(failing.admission_count(), 0);
    let stalling = Fixture::with(Behavior::Accept, NonceBehavior::Stall, |builder| {
        builder.nonce_timeout(Duration::from_millis(20))
    });
    assert_eq!(
        stalling
            .status(signed(VALID_BODY, VALID_ID, "nonce-store-timeout"))
            .await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(stalling.admission_count(), 0);
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadVector {
    name: String,
    payload_json: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VectorIdentity {
    message_id: String,
}

#[tokio::test]
async fn iris_payload_vectors_round_trip_through_admission() {
    let vectors: Vec<PayloadVector> = serde_json::from_str(include_str!(
        "../../../../testdata/webhook_payload_vectors.json"
    ))
    .expect("vectors");
    assert!(!vectors.is_empty());
    for vector in vectors {
        let identity: VectorIdentity =
            serde_json::from_str(&vector.payload_json).expect("identity");
        let fixture = Fixture::new();
        let request = signed(&vector.payload_json, &identity.message_id, &vector.name);
        assert_eq!(
            fixture.status(request).await,
            StatusCode::OK,
            "{}",
            vector.name
        );
        let (message, body) = fixture.admissions().remove(0);
        assert_eq!(
            body.as_ref(),
            vector.payload_json.as_bytes(),
            "{}",
            vector.name
        );
        assert_eq!(
            decode_message(&body).expect("decode"),
            message,
            "{}",
            vector.name
        );
    }
}

fn test_builder() -> super::TestBuilder {
    Handler::builder(
        Recorder {
            admitted: Admitted::default(),
            behavior: Behavior::Accept,
        },
        NonceStore {
            seen: Nonces::default(),
            calls: Arc::new(AtomicUsize::new(0)),
            behavior: NonceBehavior::Memory,
        },
    )
}

#[test]
fn builder_requires_token() {
    for token in ["", "   "] {
        let error = test_builder()
            .token(token)
            .build()
            .expect_err("token required");
        assert!(
            error
                .to_string()
                .starts_with("iris: webhook token is required")
        );
    }
}

#[test]
fn builder_rejects_zero_timeouts_and_normalizes_zero_body_limit() {
    assert!(
        test_builder()
            .token("t")
            .admit_timeout(Duration::ZERO)
            .build()
            .expect_err("zero admit_timeout")
            .to_string()
            .contains("admit_timeout must be positive")
    );
    assert!(
        test_builder()
            .token("t")
            .nonce_timeout(Duration::ZERO)
            .build()
            .expect_err("zero nonce_timeout")
            .to_string()
            .contains("nonce_timeout must be positive")
    );
    let handler = test_builder()
        .token(" final-token ")
        .max_body_bytes(0)
        .build()
        .expect("handler");
    assert_eq!(handler.admit_timeout, Some(DEFAULT_ADMIT_TIMEOUT));
    assert_eq!(handler.nonce_timeout, Some(DEFAULT_NONCE_TIMEOUT));
    assert_eq!(handler.max_body_bytes, DEFAULT_MAX_BODY_BYTES);
    assert!(!format!("{handler:?}").contains("final-token"));
}

#[test]
fn builder_can_disable_external_timeouts() {
    let unmanaged = test_builder()
        .token("final-token")
        .without_admit_timeout()
        .without_nonce_timeout()
        .build()
        .expect("handler without external timeouts");
    assert_eq!(unmanaged.admit_timeout, None);
    assert_eq!(unmanaged.nonce_timeout, None);
}
