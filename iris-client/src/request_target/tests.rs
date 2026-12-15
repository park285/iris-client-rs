use super::{Query, TargetError, canonical_request_target, canonical_target};

#[test]
fn canonical_target_matches_iris_query_rules() {
    let cases = [
        ("/query?term=a+b", "/query?term=a%2Bb"),
        ("/query?flag=&flag", "/query?flag&flag="),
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
    assert_eq!(
        canonical_request_target("/query?a=1&a=3"),
        Err(TargetError::DuplicateQueryKey)
    );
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
fn encoded_pairs_use_key_then_value_order_and_round_trip_reserved_octets() {
    let mut query = Query::default();
    query.push("a0", "x/y&z");
    query.push("a", "한 + %");
    query.push("~", "");
    let path = query.append_to("/events".to_owned());
    assert_eq!(path, "/events?a=%ED%95%9C%20%2B%20%25&a0=x%2Fy%26z&~=");
    assert_eq!(
        canonical_request_target(&path).as_deref(),
        Ok(path.as_str())
    );
}

#[test]
fn percent_encoding_must_decode_to_utf8_before_signing() {
    for raw in ["/?a=%80", "/?%C3=1", "/?a=%E2%82", "/?%FF", "/?a=%0x"] {
        assert_eq!(canonical_target(raw), Err(TargetError::MalformedQuery));
        assert_eq!(
            canonical_request_target(raw),
            Err(TargetError::MalformedQuery)
        );
    }
}
