use std::assert_matches;
use std::thread;

use serde::Deserialize;

use super::{
    AuthorityError, EMPTY_BODY_SHA256_HEX, Signer, Transcript, WebhookTranscript,
    normalize_message_id, parse_authority, sha256_hex, validate_authority,
};
use crate::error::ErrorKind;
use crate::request_target::{TargetError, canonical_request_target};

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
) -> Result<Vec<u8>, AuthorityError> {
    Ok(WebhookTranscript {
        authority: parse_authority(authority)?,
        method,
        target: "/webhook/iris",
        timestamp: "9003",
        nonce: "nonce-v3",
        message_id: "message-v3",
        body_sha256,
    }
    .canonical(|message, _| message.to_vec()))
}

#[test]
fn auth_contract_vectors_match_signer() {
    let vectors: Vec<AuthVector> = serde_json::from_str(AUTH_VECTORS).expect("auth vectors parse");
    assert!(!vectors.is_empty());
    for vector in vectors {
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
            continue;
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
        transcript.canonical(|message| {
            assert_eq!(
                message,
                vector.canonical_request.as_bytes(),
                "{}",
                vector.name
            );
        });
        assert_eq!(
            [transcript.sign(&signer), lowered.sign(&signer)],
            [vector.signature.as_bytes(); 2],
            "{}",
            vector.name
        );
    }
}

#[test]
fn webhook_contract_vectors_match_signer() {
    let vectors: Vec<WebhookVector> =
        serde_json::from_str(WEBHOOK_VECTORS).expect("webhook vectors parse");
    assert!(!vectors.is_empty());
    for vector in vectors {
        assert_eq!(vector.signature_version, "v3", "{}", vector.name);
        assert_eq!(
            sha256_hex(vector.body.as_bytes()),
            vector.body_sha256_hex,
            "{}",
            vector.name
        );
        let transcript = |authority| WebhookTranscript {
            authority: parse_authority(authority).unwrap(),
            method: &vector.method,
            target: &vector.target,
            timestamp: &vector.timestamp_ms,
            nonce: &vector.nonce,
            message_id: &vector.message_id,
            body_sha256: &vector.body_sha256_hex,
        };
        let signer = Signer::new(&vector.secret);
        transcript(&vector.authority).canonical(|message, _| {
            assert_eq!(
                message,
                vector.canonical_request.as_bytes(),
                "{}",
                vector.name
            );
            assert_eq!(
                signer.sign(message),
                vector.signature.as_bytes(),
                "{}",
                vector.name
            );
        });
        assert_eq!(
            transcript(&vector.authority).sign(&signer),
            vector.signature.as_bytes(),
            "{}",
            vector.name
        );
        let key = [
            vector.method.to_ascii_uppercase().as_str(),
            &vector.target,
            &vector.timestamp_ms,
            &vector.nonce,
        ]
        .join("\n");
        assert_eq!(
            transcript(&vector.authority)
                .verified_nonce_key(&signer, &vector.signature, &mut [0; 96])
                .as_deref(),
            Some(key.as_str()),
            "{}",
            vector.name
        );
        let moved = transcript("other.example:8443");
        assert_ne!(
            moved.sign(&signer),
            vector.signature.as_bytes(),
            "{}",
            vector.name
        );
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
            authority: parse_authority(authority).unwrap(),
            method: "post",
            target: "/webhook/iris",
            timestamp: "9003",
            nonce: "nonce-v3",
            message_id: "message-v3",
            body_sha256: &EMPTY_BODY_SHA256_HEX.to_uppercase(),
        };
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
        transcript.canonical(|message, _| assert_eq!(message, expected.as_bytes(), "{authority}"));
        let signer = Signer::new("secret");
        assert_eq!(transcript.sign(&signer), signer.sign(expected.as_bytes()));
        assert_eq!(transcript.authority, parse_authority(normalized).unwrap());
    }
}

#[test]
fn long_webhook_targets_preserve_the_signed_bytes_and_nonce_key() {
    let signer = Signer::new("webhook-key");
    let target = format!("/hook?data={}", "a".repeat(1024));
    let key = format!("POST\n{target}\n9003\nnonce");
    for (raw, normalized) in [
        ("[::ffff:c000:201]:00080", "[::ffff:192.0.2.1]:80"),
        (
            "[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff]:65535",
            "[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff]:65535",
        ),
    ] {
        let transcript = WebhookTranscript {
            authority: parse_authority(raw).unwrap(),
            method: "post",
            target: &target,
            timestamp: "9003",
            nonce: "nonce",
            message_id: "message",
            body_sha256: EMPTY_BODY_SHA256_HEX,
        };
        let canonical = format!("v3\n{normalized}\n{key}\nmessage\n{EMPTY_BODY_SHA256_HEX}");
        let expected = signer.sign(canonical.as_bytes());
        assert_eq!(transcript.sign(&signer), expected);
        let signature = std::str::from_utf8(&expected).unwrap();
        assert_eq!(
            transcript
                .verified_nonce_key(&signer, signature, &mut [0; 96])
                .as_deref(),
            Some(key.as_str())
        );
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
}

#[test]
fn validate_authority_rejects_invalid_inputs_as_invalid_input() {
    assert!(validate_authority("webhook.example:8443").is_ok());
    assert!(validate_authority("[2001:db8::1]:443").is_ok());
    for invalid in ["", " webhook.example", "host]", "webhook.example:0"] {
        let error = validate_authority(invalid).expect_err("invalid authority");
        assert_matches!(
            error.kind(),
            ErrorKind::InvalidInput(_),
            "{invalid:?}: {error}"
        );
    }
}

#[test]
fn request_signatures_follow_method_case_and_secret() {
    let sign = |secret: &str, method: &str| {
        Transcript {
            method,
            target: "/reply",
            timestamp: "1711600000000",
            nonce: "abc123",
            body_sha256: &sha256_hex(br#"{"room":"r"}"#),
        }
        .sign(&Signer::new(secret))
    };
    assert_ne!(sign("secret-a", "POST"), sign("secret-b", "POST"));
    assert_eq!(sign("secret-a", "POST").len(), 64);
    assert_eq!(sign("secret-a", "post"), sign("secret-a", "POST"));
}

#[test]
fn shared_signer_is_stable_across_threads() {
    let signer = Signer::new("concurrent-secret");
    let canonical = b"POST\n/reply\n1711600000000\nnonce-c\nbodyhash";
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
