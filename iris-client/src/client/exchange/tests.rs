use bytes::Bytes;
use std::assert_matches;

use super::{
    BodyBuffer, RESPONSE_READ_AHEAD_BYTES, ResponseBuffer, TRAILER_MAX_BYTES,
    TYPED_RESPONSE_MAX_BYTES, Trailer, parse_http_error,
};
use crate::error::{ErrorKind, HttpError};

#[test]
fn complete_json_frame_shares_the_input_even_with_an_oversized_hint() {
    let mut buffer = ResponseBuffer::default();
    let data = Bytes::from(String::from(" {\"msg\":\"한글\"}\n"));
    let address = data.as_ptr();
    let received = buffer.push(data, || usize::MAX).unwrap().unwrap();
    assert_eq!(received.value.as_ptr(), address);
    assert_eq!(received.value, " {\"msg\":\"한글\"}");
    assert_eq!(received.trailing, "\n");
}

#[test]
fn a_large_hint_does_not_allocate_the_entire_response_limit_on_the_first_byte() {
    let mut buffer = ResponseBuffer::default();
    assert!(
        buffer
            .push(Bytes::from_static(b"["), || usize::MAX)
            .unwrap()
            .is_none()
    );
    assert!(buffer.partial.capacity() <= RESPONSE_READ_AHEAD_BYTES);
    let tail = Bytes::from(format!("{}]", " ".repeat(RESPONSE_READ_AHEAD_BYTES)));
    let received = buffer.push(tail, || usize::MAX).unwrap().unwrap();
    assert_eq!(received.value.len(), RESPONSE_READ_AHEAD_BYTES + 2);
    assert!(received.trailing.is_empty());
}

#[test]
fn frame_splits_preserve_escapes_unicode_and_scalar_delimiters() {
    for text in [
        r#"{"body":["가\"}",{"x":2}]}"#,
        r#""a\\b\"c""#,
        "false",
        "-9.42e3",
    ] {
        let data = Bytes::from(format!("{text}\n"));
        for split in 0..text.len() {
            let mut buffer = ResponseBuffer::default();
            assert!(buffer.push(data.slice(..split), || 0).unwrap().is_none());
            let frame = buffer.push(data.slice(split..), || 0).unwrap().unwrap();
            assert_eq!(frame.value, text);
            assert_eq!(frame.trailing, "\n");
        }
    }
}

#[test]
fn a_delimiter_at_the_start_of_the_next_frame_is_trailing_data() {
    let mut buffer = ResponseBuffer::default();
    assert!(
        buffer
            .push(Bytes::from_static(b"123"), || 0)
            .unwrap()
            .is_none()
    );
    let frame = buffer
        .push(Bytes::from_static(b" []"), || 0)
        .unwrap()
        .unwrap();
    assert_eq!(frame.value, "123");
    assert_eq!(frame.trailing, " []");
}

#[test]
fn empty_frames_do_not_force_a_copy_of_the_only_data_frame() {
    let data = Bytes::from(vec![7; 512]);
    let mut buffer = BodyBuffer::Single(Bytes::new());
    for chunk in [Bytes::new(), data.clone(), Bytes::new()] {
        buffer.push(chunk, || panic!("unexpected reservation"));
    }
    let actual = buffer.finish();
    assert_eq!(actual.as_ptr(), data.as_ptr());
    assert_eq!(actual, data);
}

#[test]
fn split_frames_are_joined_in_order_even_with_a_short_hint() {
    let mut buffer = BodyBuffer::Single(Bytes::new());
    for data in [b"ab".as_slice(), b"", b"cd", b"ef"] {
        buffer.push(Bytes::from_static(data), || 1);
    }
    assert_eq!(buffer.finish(), "abcdef");
}

#[test]
fn trailer_check_rejects_non_whitespace_before_size_limits() {
    let oversized_garbage = vec![b'x'; TRAILER_MAX_BYTES + 1];
    let error = Trailer {
        seen: 0,
        total: TYPED_RESPONSE_MAX_BYTES,
    }
    .push(&oversized_garbage)
    .expect_err("non-whitespace garbage");
    assert_matches!(error.kind(), ErrorKind::UnexpectedResponseBytes);

    let oversized_spaces = vec![b' '; TRAILER_MAX_BYTES + 1];
    let error = Trailer { seen: 0, total: 0 }
        .push(&oversized_spaces)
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
            parse_http_error(body.as_bytes())
                .map(|value| value.code)
                .as_deref(),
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
        assert!(parse_http_error(body.as_bytes()).is_none(), "{body}");
    }
}

#[test]
fn error_body_is_capped_redacted_and_trimmed() {
    let long = HttpError::from_response(500, "/rooms", "x".repeat(2000).as_bytes());
    assert_eq!(long.body(), "x".repeat(512));
    let redacted = HttpError::from_response(
        500,
        "/rooms",
        b"error context Bearer abcdef1234567890 trailing",
    );
    assert_eq!(redacted.body(), "error context Bearer *** trailing");
    let filler = "x".repeat(495);
    let straddling = format!("{filler} https://user:password@host/path");
    assert_eq!(
        HttpError::from_response(500, "/rooms", straddling.as_bytes()).body(),
        format!("{filler} https://***@host")
    );
    assert_eq!(
        HttpError::from_response(500, "/rooms", b"  boom \n").body(),
        "boom"
    );
    let folded = "  Authorization:\r\n \t\u{2003}";
    assert_eq!(
        HttpError::from_response(500, "/rooms", folded.as_bytes()).body(),
        "Authorization:\r\n \t***"
    );
    assert_eq!(
        HttpError::new(500, "/rooms", "  boom \n").body(),
        "  boom \n"
    );
}

#[test]
fn error_body_cuts_before_a_split_character() {
    let body = format!("{}한글", "x".repeat(511));
    assert_eq!(
        HttpError::from_response(500, "/rooms", body.as_bytes()).body(),
        "x".repeat(511)
    );
    let invalid = [b"bad ".as_slice(), &[0xff], b" body"].concat();
    assert_eq!(
        HttpError::from_response(500, "/rooms", &invalid).body(),
        "bad \u{fffd} body"
    );
}

#[test]
fn an_uncut_body_keeps_its_trailing_incomplete_sequence_lossily() {
    assert_eq!(
        HttpError::from_response(500, "/rooms", b"bad \xed\x95").body(),
        "bad \u{fffd}"
    );
}

#[test]
fn a_cut_after_an_invalid_byte_still_drops_the_split_character() {
    let mut body = b"bad \xff ".to_vec();
    body.resize(510, b'x');
    body.extend_from_slice("한".as_bytes());
    assert_eq!(
        HttpError::from_response(500, "/rooms", &body).body(),
        format!("bad \u{fffd} {}", "x".repeat(504))
    );
}
