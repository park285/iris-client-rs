use std::thread;

use serde::Deserialize;

use super::{
    AuthorityError, EMPTY_BODY_SHA256_HEX, Signer, TargetError, Transcript, WebhookTranscript,
    canonical_request_target, canonical_target, normalize_message_id, same_authority, sha256_hex,
    validate_authority,
};
use crate::error::ErrorKind;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthVector {
    name: String,
    secret: String,
    method: String,
    target: String,
    timestamp_ms: String,
    nonce: String,
    body: String,
    body_sha256_hex: String,
    #[serde(default)]
    canonical_request: String,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    expected_status: u16,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebhookVector {
    name: String,
    signature_version: String,
    authority: String,
    secret: String,
    method: String,
    target: String,
    timestamp_ms: String,
    nonce: String,
    message_id: String,
    body: String,
    body_sha256_hex: String,
    canonical_request: String,
    signature: String,
}

const AUTH_VECTORS: &str = include_str!("../../testdata/iris_auth_vectors.json");
const WEBHOOK_VECTORS: &str = include_str!("../../testdata/webhook_signature_v3_vectors.json");

fn webhook_canonical(
    authority: &str,
    method: &str,
    body_sha256: &str,
) -> Result<String, AuthorityError> {
    WebhookTranscript {
        authority,
        method,
        target: "/webhook/iris",
        timestamp: "9003",
        nonce: "nonce-v3",
        message_id: "message-v3",
        body_sha256,
    }
    .canonical()
}

#[test]
fn auth_contract_vectors_match_signer() {
    let vectors: Vec<AuthVector> = serde_json::from_str(AUTH_VECTORS).expect("auth vectors parse");
    assert!(!vectors.is_empty());
    vectors.iter().for_each(check_auth_vector);
}

fn check_auth_vector(vector: &AuthVector) {
    assert_eq!(
        sha256_hex(vector.body.as_bytes()),
        vector.body_sha256_hex,
        "{}",
        vector.name
    );
    if vector.expected_status == 400 {
        assert_eq!(
            canonical_request_target(&vector.target),
            Err(TargetError::DuplicateQueryKey),
            "{}",
            vector.name
        );
        return;
    }
    assert_eq!(vector.expected_status, 0, "{}", vector.name);
    let target = canonical_request_target(&vector.target).expect("canonical target");
    let transcript = Transcript {
        method: &vector.method,
        target: &target,
        timestamp: &vector.timestamp_ms,
        nonce: &vector.nonce,
        body_sha256: &vector.body_sha256_hex,
    };
    let signer = Signer::new(&vector.secret);
    let lowered = vector.method.to_ascii_lowercase();
    let lowered = Transcript {
        method: &lowered,
        ..transcript
    };
    assert_eq!(
        transcript.canonical(),
        vector.canonical_request,
        "{}",
        vector.name
    );
    assert_eq!(
        [transcript.sign(&signer), lowered.sign(&signer)],
        [vector.signature.as_str(); 2],
        "{}",
        vector.name
    );
}

fn verify_webhook_vector(vector: &WebhookVector) {
    assert_eq!(vector.signature_version, "v3", "{}", vector.name);
    assert_eq!(
        sha256_hex(vector.body.as_bytes()),
        vector.body_sha256_hex,
        "{}",
        vector.name
    );
    let transcript = |authority| WebhookTranscript {
        authority,
        method: &vector.method,
        target: &vector.target,
        timestamp: &vector.timestamp_ms,
        nonce: &vector.nonce,
        message_id: &vector.message_id,
        body_sha256: &vector.body_sha256_hex,
    };
    let canonical = transcript(&vector.authority)
        .canonical()
        .expect("canonical");
    assert_eq!(canonical, vector.canonical_request, "{}", vector.name);
    let signer = Signer::new(&vector.secret);
    assert_eq!(signer.sign(&canonical), vector.signature, "{}", vector.name);
    assert_eq!(
        transcript(&vector.authority).sign(&signer),
        Ok(vector.signature.clone()),
        "{}",
        vector.name
    );
    let moved = transcript("other.example:8443");
    assert_ne!(
        moved.sign(&signer).expect("moved"),
        vector.signature,
        "{}",
        vector.name
    );
}

#[test]
fn webhook_contract_vectors_match_signer() {
    let vectors: Vec<WebhookVector> =
        serde_json::from_str(WEBHOOK_VECTORS).expect("webhook vectors parse");
    assert!(!vectors.is_empty());
    for vector in &vectors {
        verify_webhook_vector(vector);
    }
}

#[test]
fn webhook_canonical_normalizes_authority_method_and_body_hash() {
    let cases = [
        ("Webhook.Example:08443", "webhook.example:8443"),
        ("192.0.2.10", "192.0.2.10"),
        ("[2001:0DB8:0:0:0:0:0:1]:443", "[2001:db8::1]:443"),
    ];
    for (authority, normalized) in cases {
        let transcript = WebhookTranscript {
            authority,
            method: "post",
            target: "/webhook/iris",
            timestamp: "9003",
            nonce: "nonce-v3",
            message_id: "message-v3",
            body_sha256: &EMPTY_BODY_SHA256_HEX.to_uppercase(),
        };
        let canonical = transcript.canonical().expect("canonical");
        let expected = [
            "v3",
            normalized,
            "POST",
            "/webhook/iris",
            "9003",
            "nonce-v3",
            "message-v3",
            EMPTY_BODY_SHA256_HEX,
        ]
        .join("\n");
        assert_eq!(canonical, expected, "{authority}");
        let signer = Signer::new("secret");
        assert_eq!(transcript.sign(&signer), Ok(signer.sign(&expected)));
        assert!(same_authority(authority, normalized));
    }
}

#[test]
fn webhook_canonical_rejects_invalid_authority() {
    let cases = [
        ("", AuthorityError::SurroundingWhitespace),
        (" webhook.example", AuthorityError::SurroundingWhitespace),
        ("user@webhook.example", AuthorityError::InvalidHost),
        ("webhook.example/path", AuthorityError::InvalidHost),
        ("webhook.example:", AuthorityError::EmptyHostOrPort),
        ("webhook.example:0", AuthorityError::InvalidPort),
        ("[::1]:0", AuthorityError::InvalidPort),
        ("webhook.example:65536", AuthorityError::InvalidPort),
        ("2001:db8::1", AuthorityError::UnbracketedIpv6),
        ("[192.0.2.10]", AuthorityError::InvalidIpv6Host),
        ("[fe80::1%eth0]", AuthorityError::InvalidIpv6Host),
        ("[]", AuthorityError::InvalidBracketedHost),
        ("[::1]x", AuthorityError::InvalidBracketedSuffix),
        ("host]", AuthorityError::UnmatchedBrackets),
        ("webhook.example:+80", AuthorityError::InvalidPort),
        ("웹훅.example", AuthorityError::InvalidHost),
    ];
    for (authority, expected) in cases {
        assert_eq!(
            webhook_canonical(authority, "POST", EMPTY_BODY_SHA256_HEX),
            Err(expected),
            "{authority:?}"
        );
    }
    assert!(!same_authority("webhook.example:0", "webhook.example:0"));
}

#[test]
fn validate_authority_rejects_invalid_inputs_as_invalid_input() {
    assert!(validate_authority("webhook.example:8443").is_ok());
    assert!(validate_authority("[2001:db8::1]:443").is_ok());
    for invalid in ["", " webhook.example", "host]", "webhook.example:0"] {
        let error = validate_authority(invalid).expect_err("invalid authority");
        assert!(
            matches!(error.kind(), ErrorKind::InvalidInput(_)),
            "{invalid:?}: {error}"
        );
    }
}

#[test]
fn canonical_target_matches_iris_query_rules() {
    let cases = [
        ("/query?term=a+b", "/query?term=a%2Bb"),
        ("/query?flag=&flag", "/query?flag&flag="),
        (
            "/query?symbols=a%26b%3Dc%25&room%20name=%ED%95%9C%EA%B8%80%20%EC%B1%84%ED%8C%85",
            "/query?room%20name=%ED%95%9C%EA%B8%80%20%EC%B1%84%ED%8C%85&symbols=a%26b%3Dc%25",
        ),
        ("/webhook/iris?", "/webhook/iris"),
        ("/plain", "/plain"),
    ];
    for (raw, canonical) in cases {
        assert_eq!(canonical_target(raw).as_deref(), Ok(canonical), "{raw}");
    }
    for raw in ["/query?term=%", "/query?term=%GG"] {
        assert_eq!(
            canonical_target(raw),
            Err(TargetError::MalformedQuery),
            "{raw}"
        );
    }
    assert_eq!(
        canonical_target("/query?a=1&a=3").as_deref(),
        Ok("/query?a=1&a=3")
    );
    assert_eq!(
        canonical_request_target("/query?a=1&a=3"),
        Err(TargetError::DuplicateQueryKey)
    );
}

#[test]
fn request_signatures_follow_method_case_and_secret() {
    let sign = |secret: &str, method: &str| {
        Signer::new(secret).sign(
            &Transcript {
                method,
                target: "/reply",
                timestamp: "1711600000000",
                nonce: "abc123",
                body_sha256: &sha256_hex(br#"{"room":"r"}"#),
            }
            .canonical(),
        )
    };
    assert_ne!(sign("secret-a", "POST"), sign("secret-b", "POST"));
    assert_eq!(sign("secret-a", "POST").len(), 64);
    assert_eq!(sign("secret-a", "post"), sign("secret-a", "POST"));
}

#[test]
fn shared_signer_is_stable_across_threads() {
    let signer = Signer::new("concurrent-secret");
    let canonical = "POST\n/reply\n1711600000000\nnonce-c\nbodyhash";
    let expected = signer.sign(canonical);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert!((0..200).all(|_| signer.sign(canonical) == expected)));
        }
    });
}

#[test]
fn message_id_normalization_follows_identifier_grammar() {
    let at_limit = "a".repeat(256);
    let over_limit = "a".repeat(257);
    let cases = [
        ("", Some("")),
        (" \t", Some("")),
        (
            "\u{2003}room:42/message_8.1-3\t",
            Some("room:42/message_8.1-3"),
        ),
        (at_limit.as_str(), Some(at_limit.as_str())),
        (over_limit.as_str(), None),
        ("a,b", None),
        ("a\r\nb", None),
        ("message id@invalid", None),
    ];
    for (raw, expected) in cases {
        assert_eq!(normalize_message_id(raw), expected, "{raw:?}");
    }
}
