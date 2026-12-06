use super::{is_loopback_host, join_host_port};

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
