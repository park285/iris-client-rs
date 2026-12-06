use super::{
    TRAILER_MAX_BYTES, TYPED_RESPONSE_MAX_BYTES, Trailer, append_capped, parse_http_error_code,
    truncate_error_body,
};
use crate::error::ErrorKind;

#[test]
fn appended_chunks_keep_one_byte_past_the_limit() {
    let mut payload = b"ab".to_vec();
    append_capped(&mut payload, &[b'x'; 4096], 4);
    assert_eq!(payload, b"abxxx");
    append_capped(&mut payload, b"more", 4);
    assert_eq!(payload, b"abxxx");
    let mut small = Vec::new();
    append_capped(&mut small, b"ok", 4);
    assert_eq!(small, b"ok");
}

#[test]
fn trailer_check_rejects_non_whitespace_before_size_limits() {
    let oversized_garbage = vec![b'x'; TRAILER_MAX_BYTES + 1];
    let error = Trailer {
        seen: oversized_garbage.len(),
        total: TYPED_RESPONSE_MAX_BYTES + 1,
    }
    .check(&oversized_garbage)
    .expect_err("non-whitespace garbage");
    assert!(matches!(error.kind(), ErrorKind::UnexpectedResponseBytes));

    let oversized_spaces = vec![b' '; TRAILER_MAX_BYTES + 1];
    let error = Trailer {
        seen: oversized_spaces.len(),
        total: oversized_spaces.len(),
    }
    .check(&oversized_spaces)
    .expect_err("too large spaces");
    assert!(error.is_response_too_large(), "{error}");
}

#[test]
fn error_code_accepts_bounded_token_values() {
    let longest = "A".repeat(128);
    let cases = [
        (
            r#"{"code":"CLIENT_REQUEST_ID_FAILED"}"#.to_owned(),
            "CLIENT_REQUEST_ID_FAILED",
        ),
        (
            r#"{"message":"m","code":" reply.state-1_x "}"#.to_owned(),
            "reply.state-1_x",
        ),
        (
            r#"{"code":"AUTH_EPOCH_MISMATCH"}"#.to_owned(),
            "AUTH_EPOCH_MISMATCH",
        ),
        (format!(r#"{{"code":"{longest}"}}"#), longest.as_str()),
    ];
    for (body, expected) in &cases {
        assert_eq!(
            parse_http_error_code(body.as_bytes()).as_deref(),
            Some(*expected),
            "{body}"
        );
    }
}

#[test]
fn error_code_rejects_low_trust_values() {
    let oversized = format!(r#"{{"code":"{}"}}"#, "A".repeat(129));
    let cases = [
        r#"{"code":"#,
        "CLIENT_REQUEST_ID_FAILED",
        r#"{"message":"failed"}"#,
        r#"{"code":42}"#,
        r#"{"code":"FAILED with details"}"#,
        oversized.as_str(),
        r#"{"code":"CLIENT_REQUEST_ID_FAILED""#,
        r#"{"code":" AUTH_EPOCH_MISMATCH"}"#,
        r#"{"code":"AUTH_EPOCH_MISMATCH\n"}"#,
    ];
    for body in cases {
        assert_eq!(parse_http_error_code(body.as_bytes()), None, "{body}");
    }
}

#[test]
fn error_body_is_capped_redacted_and_trimmed() {
    assert!(truncate_error_body("x".repeat(2000).as_bytes()).len() <= 512);
    let redacted = truncate_error_body(b"error context Bearer abcdef1234567890 trailing");
    assert!(!redacted.contains("abcdef1234567890"), "{redacted}");
    assert_eq!(truncate_error_body(b"  boom \n"), "boom");
}

#[test]
fn error_body_cuts_before_a_split_character() {
    let body = format!("{}한글", "x".repeat(511));
    assert_eq!(truncate_error_body(body.as_bytes()), "x".repeat(511));
    let invalid = [b"bad ".as_slice(), &[0xff], b" body"].concat();
    assert_eq!(truncate_error_body(&invalid), "bad \u{fffd} body");
}

#[test]
fn an_uncut_body_keeps_its_trailing_incomplete_sequence_lossily() {
    assert_eq!(truncate_error_body(b"bad \xed\x95"), "bad \u{fffd}");
}

#[test]
fn a_cut_after_an_invalid_byte_still_drops_the_split_character() {
    let mut body = b"bad \xff ".to_vec();
    body.resize(510, b'x');
    body.extend_from_slice("한".as_bytes());
    assert_eq!(
        truncate_error_body(&body),
        format!("bad \u{fffd} {}", "x".repeat(504))
    );
}
