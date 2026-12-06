use bytes::Bytes;

use super::{
    MAX_METADATA_BYTES, MAX_MULTIPART_BODY_BYTES, MAX_SINGLE_FILE_BYTES, MAX_SINGLE_IMAGE_BYTES,
    MAX_TOTAL_IMAGE_BYTES, file_envelope, image_envelope, normalize_reply_file, validate_envelope,
    validate_images,
};
use crate::client::ReplyFile;
use crate::error::chain_text;
use crate::hmac::sha256_hex;

fn joined(chunks: &[Bytes]) -> Vec<u8> {
    chunks
        .iter()
        .flat_map(|chunk| chunk.iter().copied())
        .collect()
}

fn image_error(images: &[Bytes]) -> String {
    validate_images(images)
        .expect_err("invalid images")
        .to_string()
}

#[test]
fn image_limits_follow_runtime_policy() {
    let valid = [
        Bytes::from_static(&[0x89, b'P', b'N', b'G', 1]),
        Bytes::from_static(&[0xFF, 0xD8, 0xFF, 2]),
    ];
    assert!(validate_images(&valid).is_ok());
    assert!(image_error(&[]).contains("at least one image"));
    assert!(image_error(&[Bytes::new()]).contains("empty"));
    let many: Vec<Bytes> = (0..9_u8)
        .map(|index| Bytes::from(vec![0xFF, 0xD8, 0xFF, index]))
        .collect();
    assert!(image_error(&many).contains("too many images"));
    assert!(image_error(&[Bytes::from(vec![0; MAX_SINGLE_IMAGE_BYTES + 1])]).contains("too large"));
    let total = [
        Bytes::from(vec![0; MAX_SINGLE_IMAGE_BYTES]),
        Bytes::from(vec![0; MAX_TOTAL_IMAGE_BYTES - MAX_SINGLE_IMAGE_BYTES + 1]),
    ];
    assert!(image_error(&total).contains("payloads too large"));
}

#[test]
fn envelope_limits_cover_metadata_and_body() {
    let metadata =
        validate_envelope(MAX_METADATA_BYTES + 1, MAX_METADATA_BYTES + 1).expect_err("metadata");
    assert!(metadata.to_string().contains("metadata too large"));
    let body = validate_envelope(16, MAX_MULTIPART_BODY_BYTES + 1).expect_err("body");
    assert!(body.to_string().contains("multipart body too large"));
    let oversized = Bytes::from(vec![b'm'; MAX_METADATA_BYTES + 1]);
    let Err(error) = image_envelope(
        "b",
        oversized,
        &[Bytes::from_static(b"image")],
        &["image/png"],
    ) else {
        panic!("oversized metadata accepted");
    };
    assert!(chain_text(&error).contains("metadata too large"));
}

#[test]
fn image_envelope_is_deterministic_and_hashes_the_whole_body() {
    let images = [Bytes::from_static(&[0x89, b'P', b'N', b'G', 0, 1, 2, 3])];
    let build = || {
        image_envelope(
            "boundary-1",
            Bytes::from_static(br#"{"type":"image","room":"room"}"#),
            &images,
            &["image/png"],
        )
        .expect("envelope")
    };
    let (first, second) = (build(), build());
    let body = joined(&first.chunks);
    assert_eq!(body, joined(&second.chunks));
    assert_eq!(first.body_sha256, sha256_hex(&body));
    assert_eq!(
        first.content_type,
        "multipart/form-data; boundary=boundary-1"
    );
    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with("--boundary-1\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{\"type\":\"image\""));
    assert!(
        text.contains("name=\"image\"; filename=\"image-0\"\r\nContent-Type: image/png\r\n\r\n")
    );
    assert!(text.ends_with("\r\n--boundary-1--\r\n"));
}

#[test]
fn file_envelope_carries_metadata_then_file_part() {
    let file = ReplyFile::new(
        "분기 보고서.PDF",
        "application/pdf",
        Bytes::from_static(b"file-payload"),
    );
    let metadata = br#"{"type":"file","room":"room-a"}"#;
    let envelope = file_envelope(
        "iris-file-test-boundary",
        metadata,
        &file,
        "application/pdf",
    )
    .expect("envelope");
    let body = joined(&envelope.chunks);
    assert_eq!(envelope.body_sha256, sha256_hex(&body));
    let expected = format!(
        "--iris-file-test-boundary\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{}\r\n--iris-file-test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"분기 보고서.PDF\"\r\nContent-Type: application/pdf\r\n\r\nfile-payload\r\n--iris-file-test-boundary--\r\n",
        String::from_utf8_lossy(metadata)
    );
    assert_eq!(String::from_utf8(body).expect("utf8"), expected);
}

#[test]
fn reply_file_normalization_matches_iris_contract() {
    let file = ReplyFile::new(
        "분기 보고서 final.PDF",
        "Application/PDF",
        Bytes::from_static(b"payload"),
    );
    assert_eq!(
        normalize_reply_file(&file).expect("valid"),
        "application/pdf"
    );
    let rejected = [
        ReplyFile::new("a.txt", "text/plain", Bytes::new()),
        ReplyFile::new(
            "a.txt",
            "text/plain",
            Bytes::from(vec![0; MAX_SINGLE_FILE_BYTES + 1]),
        ),
        ReplyFile::new("a\u{85}.txt", "text/plain", Bytes::from_static(b"a")),
        ReplyFile::new("../a.txt", "text/plain", Bytes::from_static(b"a")),
        ReplyFile::new("a\".txt", "text/plain", Bytes::from_static(b"a")),
        ReplyFile::new("a;.txt", "text/plain", Bytes::from_static(b"a")),
        ReplyFile::new(
            "a.txt",
            "text/plain; charset=utf-8",
            Bytes::from_static(b"a"),
        ),
        ReplyFile::new("a.txt", "text", Bytes::from_static(b"a")),
    ];
    for file in rejected {
        assert!(normalize_reply_file(&file).is_err(), "{file:?}");
    }
}
