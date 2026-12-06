use std::str::FromStr;

use super::{
    MAX_MIME_BYTES, MediaContentType, consume_token, is_tchar, normalize_mime, parse_media_type,
};

#[test]
fn tchar_matches_rfc_9110_token_alphabet() {
    for byte in b"!#$%&'*+-.^_`|~09AZaz" {
        assert!(is_tchar(*byte), "expected tchar for {byte}");
    }
    for byte in b"()<>@,;:\\\"/[]?={} \t\r\n" {
        assert!(!is_tchar(*byte), "unexpected tchar for {byte}");
    }
}

#[test]
fn parse_media_type_splits_base_and_parameters() {
    assert_eq!(
        parse_media_type(" Application/JSON ; charset=utf-8 "),
        Some(("Application", "JSON", "; charset=utf-8 "))
    );
    assert_eq!(parse_media_type("image/png"), Some(("image", "png", "")));
    assert_eq!(parse_media_type("image/png garbage"), None);
    assert_eq!(parse_media_type("image/"), None);
    assert_eq!(parse_media_type("image"), None);
}

#[test]
fn media_content_type_validates_and_normalizes_at_construction() {
    let parsed = MediaContentType::try_from(" Application/PDF ").expect("valid");
    assert_eq!(parsed.as_str(), "application/pdf");
    assert_eq!(
        MediaContentType::from_str("image/svg+xml")
            .expect("valid")
            .as_str(),
        "image/svg+xml"
    );
    assert_eq!(consume_token("charset=utf-8"), ("charset", "=utf-8"));
    let at_limit = format!("{}/b", "a".repeat(MAX_MIME_BYTES - 2));
    assert!(normalize_mime(&at_limit).is_ok());
    let over_limit = format!("{}/b", "a".repeat(MAX_MIME_BYTES - 1));
    for invalid in [
        "",
        " ",
        "text",
        "text/",
        "/plain",
        "text/plain; charset=utf-8",
        "image/😀",
        "text/plain bad",
        &over_limit,
    ] {
        assert!(MediaContentType::try_from(invalid).is_err(), "{invalid:?}");
    }
}
