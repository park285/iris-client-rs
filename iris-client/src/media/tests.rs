use super::{normalize_request, validate_response};
use crate::error::chain_text;
use crate::types::{MediaChunkRequest, MediaChunkRequestBuilder, MediaChunkResponse, MediaKind};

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
    assert_eq!(
        normalize_request(&raw).expect("valid").message_id(),
        "message-1"
    );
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
