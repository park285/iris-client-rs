use super::{TargetError, build_target, canonical_request_target, canonical_target};

#[test]
fn canonical_target_matches_iris_query_rules() {
    let cases = [
        ("/query?term=a+b", "/query?term=a%2Bb"),
        ("/query?flag=&flag", "/query?flag&flag="),
        ("/query?&a=1&&b=2&", "/query?a=1&b=2"),
        ("/query?&&", "/query"),
        ("/query?%61=%2f&b=%252f", "/query?a=%2F&b=%252f"),
        ("/query?x=a=b&x=b", "/query?x=a%3Db&x=b"),
        ("/query?=1&b&c=&a=0", "/query?=1&a=0&b&c="),
        ("/query?a&b=&c=1&d=+", "/query?a&b=&c=1&d=%2B"),
        ("/query?a&a=&a=3&a=2", "/query?a&a=&a=2&a=3"),
        ("/query?x=%2F+y%7e", "/query?x=%2F%2By~"),
        ("/query?x=한%26a", "/query?x=%ED%95%9C%26a"),
        ("/query?x=%26%2B%25&%61=0", "/query?a=0&x=%26%2B%25"),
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
    for raw in ["/query?a=1&a=3", "/query?a&b&b=", "/query?=x&=y"] {
        assert_eq!(
            canonical_request_target(raw),
            Err(TargetError::DuplicateQueryKey),
            "{raw}"
        );
    }
}

#[test]
fn single_query_fields_preserve_separators_and_encode_once() {
    for (raw, expected) in [
        ("/q?", "/q"),
        ("/q?=", "/q?="),
        ("/q?%61", "/q?a"),
        ("/q?%61=", "/q?a="),
        ("/q?=a+b", "/q?=a%2Bb"),
        ("/q?a=b=c", "/q?a=b%3Dc"),
        ("/q?%26=%252f", "/q?%26=%252f"),
        ("/q?한=%2b", "/q?%ED%95%9C=%2B"),
    ] {
        assert_eq!(
            canonical_request_target(raw).as_deref(),
            Ok(expected),
            "{raw}"
        );
        assert_eq!(canonical_target(raw).as_deref(), Ok(expected), "{raw}");
    }
}

#[test]
fn api_and_webhook_use_distinct_duplicate_key_policies_after_decoding() {
    let input = "/events?z=0&%61=2&a=1&a&a=";
    assert_eq!(
        canonical_request_target(input),
        Err(TargetError::DuplicateQueryKey)
    );
    assert_eq!(
        canonical_target(input).as_deref(),
        Ok("/events?a&a=&a=1&a=2&z=0")
    );
}

#[test]
fn nonadjacent_duplicate_keys_still_require_a_well_formed_suffix() {
    for raw in [
        "/events?a=1&b=2&%61=3",
        "/events?a=1&b=2&a=+&x=%C3%A9",
        "/events?=1&a=2&=3",
        "/events?%26=1&a=2&%26=3",
    ] {
        assert_eq!(
            canonical_request_target(raw),
            Err(TargetError::DuplicateQueryKey),
            "{raw}"
        );
    }
    for tail in ["=%", "=ok&%FF=1", "=ok&x=%ED%A0%80", "=%C3&x=%A9", "=%F=F"] {
        let raw = format!("/events?a=1&b=2&%61{tail}");
        assert_eq!(
            canonical_request_target(&raw),
            Err(TargetError::MalformedQuery),
            "{raw}"
        );
    }
}

#[test]
fn encoded_pairs_use_key_then_value_order_and_round_trip_reserved_octets() {
    let path = build_target(
        &["/events"],
        &[
            ("a", Some("한 + %")),
            ("a0", Some("x/y&z")),
            ("skip", None),
            ("~", Some("")),
        ],
    );
    assert_eq!(path, "/events?a=%ED%95%9C%20%2B%20%25&a0=x%2Fy%26z&~=");
    assert_eq!(
        canonical_request_target("/events?a0=x%2Fy%26z&a=한 + %25&~=").as_deref(),
        Ok(path.as_str())
    );
    assert_eq!(
        canonical_request_target(&path).as_deref(),
        Ok(path.as_str())
    );
}

#[test]
fn long_query_fields_keep_the_prefix_before_the_first_reserved_byte() {
    for len in [15, 16, 17, 31, 32, 33, 4096] {
        let prefix = "x".repeat(len);
        let raw = format!("/hook?{prefix}한={prefix}+%2f");
        let expected = format!("/hook?{prefix}%ED%95%9C={prefix}%2B%2F");
        let malformed = format!("/hook?{prefix}={prefix}%FF");
        for canonicalize in [canonical_target, canonical_request_target] {
            assert_eq!(canonicalize(&raw).as_deref(), Ok(expected.as_str()));
            assert_eq!(canonicalize(&malformed), Err(TargetError::MalformedQuery));
        }
    }
}

#[test]
fn escaped_utf8_crossing_blocks_keeps_the_original_or_rejects_the_entire_field() {
    for offset in [253, 254, 255, 256, 509, 510, 511, 512] {
        let prefix = "%20".repeat(offset);
        let target = format!("/?a={prefix}%F0%9F%8C%90%ED%95%9C");
        let mixed = format!("/?a={prefix}%f0%9F%8C%90한");
        for canonicalize in [canonical_target, canonical_request_target] {
            assert_eq!(canonicalize(&target).as_deref(), Ok(target.as_str()));
            assert_eq!(canonicalize(&mixed).as_deref(), Ok(target.as_str()));
            for tail in ["%F0%9F%8C", "%F0%9F%8C%41", "%ED%A0%80", "%E0%80%80"] {
                let invalid = format!("/?a={prefix}{tail}");
                assert_eq!(canonicalize(&invalid), Err(TargetError::MalformedQuery));
            }
        }
    }
}

#[test]
fn percent_encoding_must_decode_to_utf8_before_signing() {
    for raw in [
        "/?a=%80",
        "/?%C3=1",
        "/?a=%E2%82",
        "/?a=%E2letters%82%AC",
        "/?%FF",
        "/?a=%0x",
        "/?a=1&a=2&z=%FF",
        "/?a=%ED%A0%80",
        "/?a=%2F%F",
        "/?a=1&%61=2&z=%C0%80",
    ] {
        assert_eq!(canonical_target(raw), Err(TargetError::MalformedQuery));
        assert_eq!(
            canonical_request_target(raw),
            Err(TargetError::MalformedQuery)
        );
    }
}
