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
        "https://***@iris.test/reply?token=***&ok=1",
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
fn redacts_url_credentials_and_query_secrets() {
    assert_eq!(
        redact("connect https://alice:secret@iris.test:8443/reply?token=tok123&room=1#frag"),
        "connect https://***@iris.test:8443/reply?token=***&room=1#frag"
    );
    assert_eq!(
        redact("failed https://iris.test/v1?api_key=k-1&client_secret=s-2&ok=true"),
        "failed https://iris.test/v1?api_key=***&client_secret=***&ok=true"
    );
    assert_eq!(
        redact("not a url foo://a/b@c?plain=1"),
        "not a url foo://a/b@c?plain=1"
    );
}

#[test]
fn credentials_follow_the_shared_logging_vectors() {
    for (input, expected) in [
        (
            "요청 https://h/p?token=비밀값&x=1",
            "요청 https://h/p?token=***&x=1",
        ),
        (
            "요청 https://h/p?to\u{212A}en=hidden",
            "요청 https://h/p?to\u{212A}en=***",
        ),
        (
            "요청 https://h/p?\u{17F}ecret=hidden",
            "요청 https://h/p?\u{17F}ecret=***",
        ),
        (
            "요청 https://h/p?api_\u{212A}ey=hidden;x=1",
            "요청 https://h/p?api_\u{212A}ey=***",
        ),
        ("?key=&token=a;secret=b&pwd=", "?key=&token=***&pwd="),
        ("?token=abc,def#rest next", "?token=*** next"),
        (
            "주소 postgres://사용자:암호@db/app",
            "주소 postgres://***@db/app",
        ),
        ("a://b://c@d://e@", "a://b://***@d://***@"),
        ("http://u@a@b", "http://***@a@b"),
    ] {
        assert_eq!(redact(input), expected, "{input:?}");
    }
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
