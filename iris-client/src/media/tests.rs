use std::borrow::Cow;

use super::{decode_response, normalize_request, validate_response};
use crate::error::chain_text;
use crate::types::{MediaChunkRequest, MediaChunkRequestBuilder, MediaChunkResponse, MediaKind};
use bytes::Bytes;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue};

fn base_builder() -> MediaChunkRequestBuilder {
    MediaChunkRequest::builder()
        .message_id("message-1")
        .source_generation_id(0)
        .raw_source_log_id(18)
        .source_log_id(19)
        .chat_id("9223372036854775807")
        .chat_log_id("9223372036854775806")
        .kind(MediaKind::Image)
        .media_index(0)
        .offset(0)
        .length(512 * 1024)
}

fn request() -> MediaChunkRequest {
    base_builder().build().expect("valid request")
}

fn response() -> MediaChunkResponse {
    MediaChunkResponse {
        chunk: Bytes::from_static(&[0, 1]),
        total_length: 2,
        mime_type: "image/png".to_owned(),
        sha256: "a".repeat(64),
        eof: true,
        media_count: 1,
    }
}

type BuilderCase = (
    fn(MediaChunkRequestBuilder) -> MediaChunkRequestBuilder,
    &'static str,
);
type ResponseCase = (
    fn(&mut MediaChunkResponse, &mut MediaChunkRequestBuilder),
    &'static str,
);

static REQUEST_CASES: &[BuilderCase] = &[
    (|b| b.message_id(" "), "messageId must not be blank"),
    (
        |b| b.source_generation_id(-1),
        "sourceGenerationId must be non-negative",
    ),
    (|b| b.chat_id(""), "chatId must not be blank"),
    (
        |b| b.chat_id("01"),
        "chatId must be a canonical positive decimal",
    ),
    (
        |b| b.chat_id("+1"),
        "chatId must be a canonical positive decimal",
    ),
    (
        |b| b.chat_id("9223372036854775808"),
        "chatId must be a canonical positive decimal",
    ),
    (
        |b| b.chat_log_id(" 5"),
        "chatLogId must be a canonical positive decimal",
    ),
    (
        |b| b.chat_log_id("0"),
        "chatLogId must be a canonical positive decimal",
    ),
    (|b| b.media_index(-1), "mediaIndex must be between"),
    (|b| b.media_index(10), "mediaIndex must be between"),
    (|b| b.offset(-1), "offset must be non-negative"),
    (|b| b.length(0), "length must be between"),
    (|b| b.length(524_289), "length must be between"),
    (|b| b.offset(i64::MAX), "offset plus length overflows int64"),
    (|b| b.offset(30 * 1024 * 1024), "offset must be less than"),
    (
        |b| b.offset(30 * 1024 * 1024 + 1),
        "offset must be less than",
    ),
];

static RESPONSE_CASES: &[ResponseCase] = &[
    (|r, _| r.total_length = 0, "totalLength must be between"),
    (
        |r, _| r.total_length = 30 * 1024 * 1024 + 1,
        "totalLength must be between",
    ),
    (|r, _| r.media_count = 0, "mediaCount must be between"),
    (|r, _| r.media_count = 11, "mediaCount must be between"),
    (|_, q| *q = q.clone().media_index(1), "outside mediaCount"),
    (|r, _| r.mime_type = String::new(), "mimeType is invalid"),
    (
        |r, _| r.mime_type = format!("{}/b", "a".repeat(127)),
        "mimeType is invalid",
    ),
    (
        |r, _| r.mime_type = "image/😀".to_owned(),
        "mimeType is invalid",
    ),
    (
        |r, _| r.mime_type = "image/png;private".to_owned(),
        "mimeType is invalid",
    ),
    (|r, _| r.sha256 = "A".repeat(64), "sha256 must be lowercase"),
    (|r, _| r.sha256 = "a".repeat(63), "sha256 must be lowercase"),
    (|r, _| r.sha256 = "g".repeat(64), "sha256 must be lowercase"),
    (
        |r, _| r.chunk = Bytes::new(),
        "chunk length must be between",
    ),
    (
        |_, q| *q = q.clone().length(1),
        "chunk length must be between",
    ),
    (|r, _| r.total_length = 1, "beyond totalLength"),
    (|r, _| r.total_length = 3, "eof does not match"),
    (
        |r, q| {
            *q = q.clone().length(2);
            r.chunk = Bytes::from_static(&[0]);
            r.total_length = 4;
            r.eof = false;
        },
        "non-final chunk length must equal",
    ),
];

#[test]
fn request_validation_rejects_each_invalid_field() {
    for (mutate, expected) in REQUEST_CASES {
        let builder = mutate(base_builder());
        let message = builder.build().expect_err("invalid request").to_string();
        assert!(message.contains(expected), "{message} lacks {expected}");
    }
    assert!(MediaKind::try_from("23").is_err());
    assert_eq!(MediaKind::try_from("2").expect("image"), MediaKind::Image);
    assert_eq!(
        MediaKind::try_from("27").expect("multi"),
        MediaKind::MultiImage
    );
    assert_eq!(MediaKind::try_from("18").expect("file"), MediaKind::File);
}

#[test]
fn request_normalization_trims_opaque_message_id() {
    let raw = base_builder()
        .message_id("  message-1  ")
        .build()
        .expect("valid");
    assert_eq!(raw.message_id(), "message-1");
    let checked = normalize_request(Cow::Borrowed(&raw)).expect("valid");
    std::assert_matches!(checked, Cow::Borrowed(_));
    let mut padded = raw.clone();
    padded.message_id = "  message-1  ".to_owned();
    assert_eq!(
        normalize_request(Cow::Borrowed(&padded)).unwrap().as_ref(),
        &raw
    );
    assert_eq!(padded.message_id(), "  message-1  ");
}

#[test]
fn response_validation_rejects_semantic_drift() {
    for (mutate, expected) in RESPONSE_CASES {
        let mut response = response();
        let mut builder = base_builder();
        mutate(&mut response, &mut builder);
        let request = builder.build().expect("valid request");
        let message = validate_response(&response, &request).expect_err("invalid");
        let message = chain_text(&message);
        assert!(message.contains(expected), "{message} lacks {expected}");
    }
    assert!(validate_response(&response(), &request()).is_ok());
}

#[test]
fn final_chunks_accept_short_and_full_payloads_at_the_total_size_limit() {
    let total_length = 30 * 1024 * 1024;
    for length in [1, 2, 3, 100, 512 * 1024] {
        let data = vec![0xa5; length];
        let request = base_builder()
            .offset(total_length - i64::try_from(length).expect("chunk length"))
            .build()
            .expect("final chunk request");
        let response = MediaChunkResponse {
            chunk: data.into(),
            total_length,
            ..response()
        };
        validate_response(&response, &request).expect("valid final chunk");
    }
}

#[test]
fn media_response_requires_exactly_one_strict_metadata_header_and_raw_bytes() {
    let valid = format!(
        r#"{{"totalLength":2,"mimeType":"image/png","sha256":"{}","eof":true,"mediaCount":1}}"#,
        "a".repeat(64)
    );
    let body = Bytes::from_static(&[0, 1]);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    assert!(decode_response(&headers, body.clone()).is_err());
    for invalid in [
        valid.replace(
            r#""mediaCount":1"#,
            r#""mediaCount":1,"path":"/private/cache""#,
        ),
        valid.replace(r#","mediaCount":1"#, ""),
        valid.replace(r#""mediaCount":1"#, r#""mediaCount":1,"mediaCount":1"#),
        format!("{valid}{{}}"),
        valid.replace(r#""eof":true"#, r#""eof":null"#),
        valid.replace("mediaCount", "MediaCount"),
        format!("{}{valid}", " ".repeat(1024)),
    ] {
        headers.insert("x-iris-media", HeaderValue::from_str(&invalid).unwrap());
        assert!(
            decode_response(&headers, body.clone()).is_err(),
            "{invalid}"
        );
    }
    headers.insert("x-iris-media", HeaderValue::from_str(&valid).unwrap());
    check_declared_length(&mut headers, &body);
    for (key, value) in [
        ("x-iris-media", valid.as_str()),
        (CONTENT_TYPE.as_str(), "application/octet-stream"),
        (CONTENT_ENCODING.as_str(), "gzip"),
        (CONTENT_LENGTH.as_str(), "2"),
    ] {
        let mut repeated = headers.clone();
        repeated.append(key, HeaderValue::from_str(value).unwrap());
        assert!(decode_response(&repeated, body.clone()).is_err());
    }
}

fn check_declared_length(headers: &mut HeaderMap, body: &Bytes) {
    assert_eq!(decode_response(headers, body.clone()).unwrap(), response());
    for invalid in ["", "1", "3", "+2", "2, 2", "18446744073709551616"] {
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static(invalid));
        assert!(decode_response(headers, body.clone()).is_err(), "{invalid}");
    }
    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("2"));
    assert_eq!(decode_response(headers, body.clone()).unwrap(), response());
}

#[test]
fn chunk_boundaries_reject_empty_oversized_and_inconsistent_final_payloads() {
    let cases = [
        (2, 2, 2, 0, true),
        (1, 2, 2, 1, false),
        (0, 2, 3, 3, true),
        (1, 2, 2, 2, true),
        (0, 2, 2, 2, false),
        (0, 2, 3, 2, true),
    ];
    for (offset, requested, total_length, actual, eof) in cases {
        let request = base_builder()
            .offset(offset)
            .length(requested)
            .build()
            .expect("valid request");
        let response = MediaChunkResponse {
            chunk: vec![0xa5; actual].into(),
            total_length,
            eof,
            ..response()
        };
        assert!(
            validate_response(&response, &request).is_err(),
            "offset={offset} requested={requested} total={total_length} actual={actual} eof={eof}"
        );
    }
}
