use std::assert_matches;
use std::borrow::Cow;

use super::{redact, redact_cow, redacted_url};

#[test]
fn redacts_header_values_and_tokens() {
    let cases = [
        (
            "error context Bearer abcdef1234567890 trailing",
            "abcdef1234567890",
        ),
        (
            "error context Bearer\ttabbed-secret trailing",
            "tabbed-secret",
        ),
        (
            "error context X-Iris-Secret: abcdef1234567890 trailing",
            "abcdef1234567890",
        ),
        ("error context X-Iris-Secret:\tabc123 trailing", "abc123"),
        ("error context X-Iris-Secret:abc123 trailing", "abc123"),
        ("X-Iris-Signature: deadbeef9876", "deadbeef9876"),
        ("authorization: bearer abc123", "abc123"),
        ("Authorization: Basic dXNlcjpwYXNz", "dXNlcjpwYXNz"),
        ("X-Iris-Token: token-value-xyz", "token-value-xyz"),
        ("X-API-Key: key-12345", "key-12345"),
        ("Cookie: session=secret-cookie", "secret-cookie"),
        ("Set-Cookie: id=abc; HttpOnly", "abc"),
        ("signature=deadbeefcafe more", "deadbeefcafe"),
        ("signature = spaced-secret, next", "spaced-secret"),
        ("signature=\"quoted-secret\"", "quoted-secret"),
        ("signature = 'single-quoted'", "single-quoted"),
    ];
    for (input, secret) in cases {
        let output = redact(input);
        assert!(!output.contains(secret), "{input:?} -> {output:?}");
        assert!(output.contains("***"), "{output}");
    }
}

#[test]
fn header_redaction_stops_at_the_line_end() {
    assert_eq!(
        redact("authorization: Basic Zm9v\nnext line"),
        "authorization: ***\nnext line"
    );
    assert_eq!(redact("signature=abc, other"), "signature=***, other");
    assert_eq!(
        redact("signature = \"secret-hex\", other"),
        "signature = \"***\", other"
    );
    assert_eq!(redact("plain text"), "plain text");
}

#[test]
fn folded_headers_redact_across_obs_fold_continuations() {
    assert_eq!(
        redact("authorization:\nerror: quota exceeded"),
        "authorization:\nerror: quota exceeded"
    );
    assert_eq!(
        redact("Cookie:  \r\nretry later\nX-API-Key: key-1"),
        "Cookie:  \r\nretry later\nX-API-Key: ***"
    );
    assert_eq!(
        redact("Authorization:\r\n  Bearer folded-secret\r\nnext"),
        "Authorization:\r\n  ***\r\nnext"
    );
    assert_eq!(
        redact("Authorization: part1\r\n  part2\n\tpart3\r\nnext: ok"),
        "Authorization: ***\r\nnext: ok"
    );
    assert_eq!(redact("x-iris-token:"), "x-iris-token:");
}

#[test]
fn redact_cow_borrows_when_clean_or_already_redacted() {
    for clean in [
        "plain error message",
        "Authorization: ***\nBearer ***",
        "X-Iris-Signature: ***",
        "signature=\"***\"",
        "signature = ***",
        "signature=\"\"",
        "mysignature=ok",
    ] {
        assert_matches!(
            redact_cow(clean),
            Cow::Borrowed(_),
            "expected borrowed for {clean:?}"
        );
    }
    assert_matches!(
        redact_cow("Bearer\tsecret-123"),
        Cow::Owned(ref value) if value == "Bearer\t***",
    );
}

#[test]
fn redacted_url_strips_userinfo_query_and_fragment() {
    assert_eq!(
        redacted_url("https://user:secret@iris.test:8443/reply?token=1#frag"),
        "https://iris.test:8443/reply"
    );
    assert_eq!(
        redacted_url("https://user@pass@iris.test/a@b#hidden?token=1"),
        "https://iris.test/a@b"
    );
    assert_eq!(redacted_url(" /rooms/a@b?token=1 "), "/rooms/a@b");
    assert_eq!(redacted_url("  ?token=1  "), "request");
    assert_eq!(redacted_url("   "), "");
}
