use std::io::Write as _;

use bytes::Bytes;

use super::{
    Envelope, MAX_METADATA_BYTES, MAX_MULTIPART_BODY_BYTES, MAX_SINGLE_FILE_BYTES,
    MAX_SINGLE_IMAGE_BYTES, MAX_TOTAL_IMAGE_BYTES, Metadata, file_envelope, image_envelope,
    validate_images,
};
use crate::error::chain_text;
use crate::hmac::sha256_hex;
use crate::types::{MediaMetadata, PartSpec, ReplyFile};

fn png(index: usize, data: &Bytes) -> PartSpec<'_> {
    PartSpec {
        index,
        data,
        content_type: "image/png",
        file_name: None,
    }
}

fn encoded(boundary: &str, json: &[u8]) -> Metadata {
    let mut metadata = Metadata::new(boundary.len(), 1, json.len());
    metadata.write_all(json).unwrap();
    metadata
}

fn joined(envelope: Envelope) -> Vec<u8> {
    let bytes: Vec<_> = envelope.body.flatten().collect();
    assert_eq!(envelope.length, bytes.len() as u64);
    assert_eq!(
        envelope.body_sha256.as_slice(),
        sha256_hex(&bytes).as_bytes()
    );
    bytes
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
    let file =
        ReplyFile::new("a.txt", "text/plain", Bytes::from_static(b"payload")).expect("valid file");
    let images = [png(0, file.data())];
    let exact = vec![b'm'; MAX_METADATA_BYTES];
    file_envelope("b", encoded("b", &exact), &file).expect("metadata at limit");
    image_envelope("b", encoded("b", &exact), &images).expect("metadata at limit");
    let metadata = vec![b'm'; MAX_METADATA_BYTES + 1];
    let file_error =
        file_envelope("b", encoded("b", &metadata), &file).expect_err("oversized file metadata");
    let image_error = image_envelope("b", encoded("b", &metadata), &images)
        .expect_err("oversized image metadata");
    assert!(chain_text(&file_error).contains("metadata too large"));
    assert_eq!(chain_text(&image_error), chain_text(&file_error));

    let image = Bytes::from(vec![0; MAX_MULTIPART_BODY_BYTES / 8]);
    let images: [_; 8] = std::array::from_fn(|index| png(index, &image));
    let body =
        image_envelope("b", encoded("b", b""), &images).expect_err("framing exceeds body limit");
    assert!(chain_text(&body).contains("multipart body too large"));
}

#[test]
fn oversized_escaped_metadata_reports_its_full_wire_length_without_storing_the_excess() {
    let room = "방\n\"".repeat(32_768);
    let data = Bytes::from_static(b"image");
    let images = [png(0, &data)];
    let meta = MediaMetadata {
        client_request_id: None,
        kind: "image",
        room: &room,
        thread_id: Some("42"),
        images: Some(&images),
        files: None,
    };
    let length = serde_json::to_vec(&meta).unwrap().len();
    let boundary = "boundary";
    let encoded = Metadata::encode(boundary.len(), &meta).unwrap();
    assert!(
        encoded.headers.len()
            <= encoded.boundary_end + Metadata::DISPOSITION.len() + MAX_METADATA_BYTES
    );
    let error = image_envelope(boundary, encoded, &images).unwrap_err();
    assert!(
        chain_text(&error).contains(&format!("metadata too large ({length} bytes, max 65536)"))
    );
}

#[test]
fn image_envelope_is_deterministic_and_hashes_the_whole_body() {
    let image = Bytes::from_static(&[0x89, b'P', b'N', b'G', 0, 1, 2, 3]);
    let build = || {
        image_envelope(
            "boundary-1",
            encoded("boundary-1", br#"{"type":"image","room":"room"}"#),
            &[png(0, &image)],
        )
        .expect("envelope")
    };
    let (first, second) = (build(), build());
    assert_eq!(
        first.content_type,
        "multipart/form-data; boundary=boundary-1"
    );
    let body = joined(first);
    assert_eq!(body, joined(second));
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.starts_with(
            "--boundary-1\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{\"type\":\"image\""
        )
    );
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
    )
    .expect("valid file");
    let metadata = br#"{"type":"file","room":"room-a"}"#;
    let boundary = "iris-file-test-boundary";
    let envelope = file_envelope(boundary, encoded(boundary, metadata), &file).expect("envelope");
    let body = joined(envelope);
    let expected = format!(
        "--iris-file-test-boundary\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{}\r\n--iris-file-test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"분기 보고서.PDF\"\r\nContent-Type: application/pdf\r\n\r\nfile-payload\r\n--iris-file-test-boundary--\r\n",
        String::from_utf8_lossy(metadata)
    );
    assert_eq!(String::from_utf8(body).expect("utf8"), expected);
}

#[test]
fn reply_file_validates_and_normalizes_at_construction() {
    let file = ReplyFile::new(
        "분기 보고서 final.PDF",
        "Application/PDF",
        Bytes::from_static(b"payload"),
    )
    .expect("valid");
    assert_eq!(file.content_type().as_str(), "application/pdf");
    let rejected = [
        ("a.txt", "text/plain", Bytes::new()),
        (
            "a.txt",
            "text/plain",
            Bytes::from(vec![0; MAX_SINGLE_FILE_BYTES + 1]),
        ),
        ("a\u{85}.txt", "text/plain", Bytes::from_static(b"a")),
        ("../a.txt", "text/plain", Bytes::from_static(b"a")),
        ("a\".txt", "text/plain", Bytes::from_static(b"a")),
        ("a;.txt", "text/plain", Bytes::from_static(b"a")),
        (
            "a.txt",
            "text/plain; charset=utf-8",
            Bytes::from_static(b"a"),
        ),
        ("a.txt", "text", Bytes::from_static(b"a")),
    ];
    for (name, content_type, data) in rejected {
        assert!(
            ReplyFile::new(name, content_type, data).is_err(),
            "{name:?} {content_type:?}"
        );
    }
}
