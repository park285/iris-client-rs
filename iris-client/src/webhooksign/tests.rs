use bytes::Bytes;
use http::{HeaderValue, Method, Request, header};

use super::{WebhookSigner, sign_request, sign_with};
use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_MESSAGE_ID, IRIS_NONCE, IRIS_SIGNATURE, IRIS_SIGNATURE_VERSION,
    IRIS_TIMESTAMP, Signer, sha256_hex,
};

const BODY: &str = r#"{"messageId":"kakao-log-g7-123456-default","text":"hello","room":"room-1","userId":"user-1"}"#;
const BODY_SHA256: &str = "996ab617569cab40a0826be05713794c853df741efd0813b6a61a95c77698404";

fn request(uri: &str, host: Option<&str>, message_id: Option<&str>, body: &str) -> Request<Bytes> {
    let mut builder = Request::builder().method(Method::POST).uri(uri);
    if let Some(host) = host {
        builder = builder.header(header::HOST, host);
    }
    if let Some(message_id) = message_id {
        builder = builder.header(IRIS_MESSAGE_ID, message_id);
    }
    builder
        .body(Bytes::copy_from_slice(body.as_bytes()))
        .expect("request")
}

fn header<'a>(request: &'a Request<Bytes>, name: &http::HeaderName) -> &'a str {
    request.headers()[name].to_str().expect("header text")
}

#[test]
fn hosts_that_are_not_text_are_refused() {
    let mut signed = request(
        "https://webhook.example/webhook/iris",
        None,
        Some("kakao-log-g7-123456-default"),
        BODY,
    );
    signed.headers_mut().insert(
        header::HOST,
        HeaderValue::from_bytes(b"webhook.example\xff").expect("opaque host"),
    );
    assert!(sign_with(&mut signed, "webhook-secret", "9003", "webhook-v3-n1").is_err());
}

#[test]
fn a_second_host_header_is_refused_even_after_an_empty_one() {
    let mut signed = request(
        "https://webhook.example/webhook/iris",
        Some(""),
        Some("kakao-log-g7-123456-default"),
        BODY,
    );
    signed
        .headers_mut()
        .append(header::HOST, HeaderValue::from_static("other.example"));
    let error = sign_with(&mut signed, "webhook-secret", "9003", "webhook-v3-n1")
        .expect_err("two Host headers")
        .to_string();
    assert!(error.contains("more than one Host header"), "{error}");
}

#[test]
fn sign_matches_webhook_v3_contract_vector() {
    let mut signed = request(
        "https://Webhook.Example:08443/webhook/iris",
        Some("webhook.example:8443"),
        Some("kakao-log-g7-123456-default"),
        BODY,
    );
    sign_with(&mut signed, "webhook-secret", "9003", "webhook-v3-n1").expect("sign");
    assert_eq!(header(&signed, &IRIS_SIGNATURE_VERSION), "v3");
    assert_eq!(header(&signed, &IRIS_TIMESTAMP), "9003");
    assert_eq!(header(&signed, &IRIS_NONCE), "webhook-v3-n1");
    assert_eq!(header(&signed, &IRIS_BODY_SHA256), BODY_SHA256);
    assert_eq!(
        header(&signed, &IRIS_SIGNATURE),
        "13ef0a9d37b8230cf385f54189ce835191d73e9fb8e0e4f228418e080c92a5d9"
    );
    assert_eq!(signed.body().as_ref(), BODY.as_bytes());
}

#[test]
fn sign_request_signs_canonical_target_with_fresh_nonce() {
    let body = r#"{"messageId":"message-123","text":"hello"}"#;
    let uri = "https://iris.example/webhook/iris?z=last&a=first";
    let mut signed = request(uri, None, Some("message-123"), body);
    sign_request(&mut signed, "webhook-secret").expect("sign");
    assert_eq!(header(&signed, &IRIS_SIGNATURE_VERSION), "v3");
    assert_eq!(
        header(&signed, &IRIS_BODY_SHA256),
        sha256_hex(body.as_bytes())
    );
    let (timestamp, nonce) = (
        header(&signed, &IRIS_TIMESTAMP),
        header(&signed, &IRIS_NONCE),
    );
    assert!(
        timestamp.parse::<i64>().is_ok_and(|millis| millis > 0),
        "{timestamp}"
    );
    assert_eq!(nonce.len(), 32);
    let canonical = format!(
        "v3\niris.example\nPOST\n/webhook/iris?a=first&z=last\n{timestamp}\n{nonce}\nmessage-123\n{}",
        sha256_hex(body.as_bytes()),
    );
    assert_eq!(
        header(&signed, &IRIS_SIGNATURE).as_bytes(),
        Signer::new("webhook-secret").sign(canonical.as_bytes())
    );
}

#[test]
fn reused_signer_refreshes_the_nonce_and_signs_the_current_body() {
    let signer = WebhookSigner::new("  webhook-secret  ").expect("signer");
    assert!(!format!("{signer:?}").contains("webhook-secret"));
    let mut outgoing = request(
        "https://iris.example/webhook/iris",
        Some("iris.example"),
        Some(" message-123 "),
        BODY,
    );
    signer.sign_request(&mut outgoing).expect("first signature");
    let first_nonce = outgoing.headers()[&IRIS_NONCE].clone();
    *outgoing.body_mut() = Bytes::from_static(br#"{"messageId":"message-123","text":"updated"}"#);
    signer
        .sign_request(&mut outgoing)
        .expect("second signature");
    let nonce = header(&outgoing, &IRIS_NONCE);
    assert_ne!(nonce, first_nonce);
    assert_eq!(
        outgoing.headers().get_all(&IRIS_SIGNATURE).iter().count(),
        1
    );
    assert_eq!(header(&outgoing, &IRIS_MESSAGE_ID), "message-123");
    let timestamp = header(&outgoing, &IRIS_TIMESTAMP);
    let hash = sha256_hex(outgoing.body());
    assert_eq!(header(&outgoing, &IRIS_BODY_SHA256), hash);
    let canonical =
        format!("v3\niris.example\nPOST\n/webhook/iris\n{timestamp}\n{nonce}\nmessage-123\n{hash}");
    assert_eq!(
        header(&outgoing, &IRIS_SIGNATURE).as_bytes(),
        Signer::new("webhook-secret").sign(canonical.as_bytes())
    );
}

#[test]
fn reused_signer_rejects_blank_keys_and_leaves_rejected_requests_intact() {
    assert!(WebhookSigner::new(" \t ").is_err());
    let signer = WebhookSigner::new("webhook-secret").expect("signer");
    let mut rejected = request(
        "https://iris.example/webhook/iris",
        Some("other.example"),
        Some(" message-123 "),
        BODY,
    );
    let original = rejected.headers().clone();
    assert!(signer.sign_request(&mut rejected).is_err());
    assert_eq!(rejected.headers(), &original);
    *rejected.method_mut() = Method::GET;
    let error = signer.sign_request(&mut rejected).expect_err("non-POST");
    assert!(error.to_string().contains("method must be POST"));
    assert_eq!(rejected.headers(), &original);
}

#[test]
fn sign_rejects_missing_inputs_and_non_post_methods() {
    let error = |mut request: Request<Bytes>, secret: &str| {
        sign_with(&mut request, secret, "9003", "nonce")
            .expect_err("rejected")
            .to_string()
    };
    assert!(
        error(
            request("https://iris.example/webhook/iris", None, None, ""),
            "webhook-secret"
        )
        .contains("exactly one")
    );
    assert!(
        error(
            request("https://iris.example/webhook/iris", None, Some("m-1"), ""),
            " "
        )
        .contains("secret is required")
    );
    for method in [Method::GET, Method::from_bytes(b"post").expect("method")] {
        let mut signed = request("https://iris.example/webhook/iris", None, Some("m-1"), "");
        *signed.method_mut() = method;
        assert!(error(signed, "webhook-secret").contains("request method must be POST"));
    }
    let mut doubled = request(
        "https://iris.example/webhook/iris",
        None,
        Some("message-123"),
        "",
    );
    doubled
        .headers_mut()
        .append(IRIS_MESSAGE_ID, HeaderValue::from_static("forged"));
    assert!(error(doubled, "webhook-secret").contains("exactly one"));
    let mut blank_nonce = request("https://iris.example/webhook/iris", None, Some("m-1"), "");
    let missing = sign_with(&mut blank_nonce, "webhook-secret", "9003", " ").expect_err("nonce");
    assert!(
        missing
            .to_string()
            .contains("timestamp and nonce are required")
    );
}

#[test]
fn sign_rejects_non_canonical_message_ids() {
    for message_id in ["mid 1", "mid#1", "메시지-1", &"a".repeat(257)] {
        let mut signed = request("https://iris.example/webhook/iris", None, None, "");
        signed.headers_mut().insert(
            IRIS_MESSAGE_ID,
            HeaderValue::from_bytes(message_id.as_bytes()).expect("value"),
        );
        let error =
            sign_with(&mut signed, "webhook-secret", "9003", "nonce").expect_err("rejected");
        assert!(
            error.to_string().contains("non-canonical byte"),
            "{message_id}: {error}"
        );
    }
}

#[test]
fn sign_requires_host_and_url_authority_parity() {
    let cases = [
        ("https://webhook.example:8443/webhook", None, None),
        (
            "https://Webhook.Example:08443/webhook",
            Some("webhook.example:8443"),
            None,
        ),
        (
            "https://[2001:0db8::1]:08443/webhook",
            Some("[2001:db8::1]:8443"),
            None,
        ),
        (
            "https://webhook.example/webhook",
            Some("other.example"),
            Some("does not match"),
        ),
        (
            "https://webhook.example/webhook",
            Some(" webhook.example"),
            Some("surrounding whitespace"),
        ),
    ];
    for (uri, host, expected) in cases {
        let mut signed = request(uri, host, Some("message-123"), "");
        let outcome = sign_with(&mut signed, "webhook-secret", "9003", "nonce-v3");
        match expected {
            None => assert!(outcome.is_ok(), "{uri} {host:?}: {outcome:?}"),
            Some(text) => {
                let error = outcome.expect_err("mismatch").to_string();
                assert!(error.contains(text), "{error}");
            }
        }
    }
}

#[test]
fn sign_replaces_message_id_with_normalized_value() {
    let mut signed = request(
        "https://iris.example/webhook/iris",
        None,
        Some(" message-123 "),
        "",
    );
    sign_with(&mut signed, "webhook-secret", "9003", "nonce").expect("sign");
    let mut values = signed.headers().get_all(IRIS_MESSAGE_ID).iter();
    assert_eq!(values.next().unwrap(), "message-123");
    assert_eq!(values.next(), None);
}
