use std::num::NonZeroU16;

use super::{is_loopback_host, join_host_port, parse, parse_base_endpoint};

#[test]
fn parse_trims_input_and_only_trailing_separators() {
    let endpoint = parse("  https://iris.example/tenant//bridge///  ").expect("parse");
    assert_eq!(endpoint.as_str(), "https://iris.example/tenant//bridge");
    assert_eq!(endpoint.scheme(), "https");
    assert_eq!(endpoint.hostname(), "iris.example");
    assert_eq!(endpoint.port(), None);
    let public = parse_base_endpoint("https://iris.example/deployment///").expect("parse");
    assert_eq!(public.as_str(), "https://iris.example/deployment");
    assert!(parse_base_endpoint("https://iris<test>.invalid").is_err());
}

#[test]
fn parse_rejects_unsafe_or_ambiguous_shapes() {
    for raw in [
        "",
        "/relative",
        "mailto:iris@example.com",
        "ftp://iris.example",
        "https:///missing-host",
        "https://user:password@iris.example",
        "https://@iris.example",
        "https://iris.example?",
        "https://iris.example?mode=h3",
        "https://iris.example#fragment",
        "https://iris.example/#fragment",
        "https://iris.example/tenant#fragment",
        "https://a:b:c",
        "https://iris.example:",
        "https://iris.example:0",
        "http://127.0.0.1:99999",
        "https://[::1]:",
        "https://[::1]:0",
        "https://[fe80::1%25eth0]:3000",
        "https://[fe80::1%eth0]:3000",
        "https://iris<test>.invalid",
        "https://iris%2eexample",
        "https://127.0.0.1%2f",
        "https://evil%00.test",
        "https://iris.example/a b",
    ] {
        assert!(parse(raw).is_err(), "{raw:?}");
    }
}

#[test]
fn parse_errors_never_echo_the_input() {
    let malformed =
        parse("https://user:do-not-log-this-value@iris.example/%zz").expect_err("reject");
    assert!(!malformed.contains("do-not-log-this-value"), "{malformed}");
    let port = parse("https://iris.example:do-not-log-this-port-value").expect_err("reject");
    assert!(port.contains("port"), "{port}");
    assert!(!port.contains("do-not-log-this-port-value"), "{port}");
}

#[test]
fn parse_keeps_bracketed_ipv6_hosts() {
    let endpoint = parse("https://[::1]:3000/iris").expect("parse");
    assert_eq!(endpoint.hostname(), "::1");
    assert_eq!(endpoint.port(), NonZeroU16::new(3000));
    assert_eq!(endpoint.host(), "[::1]:3000");
    assert!(parse("https://[127.0.0.1]:3000").is_err());
}

#[test]
fn parse_keeps_ports_in_range() {
    let lowest = parse("http://127.0.0.1:1").expect("lowest port");
    let highest = parse("https://iris.example:65535/iris").expect("highest port");
    assert_eq!(
        (lowest.port(), highest.port(), highest.as_str()),
        (
            NonZeroU16::new(1),
            NonZeroU16::new(65535),
            "https://iris.example:65535/iris"
        )
    );
}

#[test]
fn loopback_hosts_are_recognised() {
    for host in [
        "localhost",
        "LOCALHOST",
        "127.0.0.1",
        "127.8.9.10",
        "::1",
        "::ffff:127.0.0.1",
    ] {
        assert!(is_loopback_host(host), "{host}");
    }
    for host in [
        "example.com",
        "0.0.0.0",
        "::",
        "10.0.0.1",
        "localhost.example",
    ] {
        assert!(!is_loopback_host(host), "{host}");
    }
}

#[test]
fn authorities_bracket_ipv6_hosts() {
    assert_eq!(join_host_port("::1", 443), "[::1]:443");
    assert_eq!(join_host_port("iris.test", 31001), "iris.test:31001");
}
