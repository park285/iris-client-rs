use std::borrow::Cow;

use super::{checked_chunk_length, normalize_request, validate_response};
use crate::error::chain_text;
use crate::types::{MediaChunkRequest, MediaChunkRequestBuilder, MediaChunkResponse, MediaKind};
use base64ct::{Base64, Encoding};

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
        chunk_base64: "AAE=".to_owned(),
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
        |r, _| r.chunk_base64 = String::new(),
        "decoded chunk length must be between",
    ),
    (|r, _| r.chunk_base64 = "AAE".to_owned(), "canonical base64"),
    (
        |r, _| r.chunk_base64 = "AAF=".to_owned(),
        "canonical base64",
    ),
    (
        |r, _| r.chunk_base64 = "AA=E".to_owned(),
        "canonical base64",
    ),
    (
        |r, _| r.chunk_base64 = "AAE\n".to_owned(),
        "canonical base64",
    ),
    (
        |r, _| r.chunk_base64 = "AA-_".to_owned(),
        "canonical base64",
    ),
    (
        |_, q| *q = q.clone().length(1),
        "decoded chunk length must be between",
    ),
    (|r, _| r.total_length = 1, "beyond totalLength"),
    (|r, _| r.total_length = 3, "eof does not match"),
    (
        |r, q| {
            *q = q.clone().length(2);
            r.chunk_base64 = "AA==".to_owned();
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
            chunk_base64: Base64::encode_string(&data),
            total_length,
            ..response()
        };
        validate_response(&response, &request).expect("valid final chunk");
        assert_eq!(
            checked_chunk_length(&response.chunk_base64, request.length()).expect("chunk bytes"),
            i64::try_from(data.len()).unwrap()
        );
    }
}

#[test]
fn all_ascii_substitutions_match_the_canonical_decoder() {
    for input in ["QUJDAA==", "QUJDAAE=", "QUJD+/8A"] {
        for index in 0..input.len() {
            for byte in 0..=127_u8 {
                let mut encoded = input.to_owned();
                encoded.replace_range(index..=index, &char::from(byte).to_string());
                let expected = Base64::decode_vec(&encoded).ok().map(|data| data.len());
                assert_eq!(
                    super::canonical_base64_length(encoded.as_bytes()),
                    expected,
                    "{encoded:?}",
                );
            }
        }
        for end in 1..input.len() {
            let partial = &input[..end];
            let expected = Base64::decode_vec(partial).ok().map(|data| data.len());
            assert_eq!(super::canonical_base64_length(partial.as_bytes()), expected);
        }
    }
}

#[test]
fn base64_padding_is_only_valid_at_the_end_of_the_whole_chunk() {
    let batch = 1024 * 3;
    for length in [batch - 2, batch - 1, batch, batch + 1, 2 * batch - 1] {
        let encoded = Base64::encode_string(&vec![0x7b; length]);
        let decoded = checked_chunk_length(&encoded, 512 * 1024).unwrap();
        assert_eq!(decoded, i64::try_from(length).unwrap());
        let mut extended = encoded;
        extended.push_str("AQ==");
        let result = checked_chunk_length(&extended, 512 * 1024);
        assert_eq!(result.is_ok(), length.is_multiple_of(3));
    }
}

#[test]
fn base64_interior_and_final_quartets_follow_whole_input_decoding() {
    let boundary = super::BASE64_SCAN_BLOCK;
    let base = "QUJD".repeat(boundary / 2);
    for index in [
        0,
        boundary - 2,
        boundary - 1,
        boundary,
        base.len() - 2,
        base.len() - 1,
    ] {
        for replacement in ["=", "!", "0", "/", "+", "\n", "\r", "한"] {
            let mut encoded = base.clone();
            encoded.replace_range(index..=index, replacement);
            let expected = Base64::decode_vec(&encoded).ok().map(|data| data.len());
            let actual = checked_chunk_length(&encoded, 512 * 1024)
                .ok()
                .and_then(|n| usize::try_from(n).ok());
            assert_eq!(actual, expected, "{index} {replacement:?}");
        }
    }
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
            chunk_base64: Base64::encode_string(&vec![0xa5; actual]),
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
