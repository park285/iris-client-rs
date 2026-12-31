use std::assert_matches;
use std::future::ready;
use std::io::Write;
use std::time::Duration;

use http::Method;
use http::header::CONNECTION;

use super::support::{Reply, TOKEN, serve, serve_protected, success_for};
use crate::client::{Client, TransportKind};
use crate::error::{ErrorKind, HttpError, chain_text};
use crate::types::TextOptions;

#[tokio::test]
async fn http1_transport_allows_only_loopback_probes() {
    let server = serve(|_| ready(Reply::text(200, "ready"))).await;
    let client = Client::builder()
        .base_url(server.url())
        .bot_token(TOKEN)
        .transport(TransportKind::Http1)
        .build()
        .expect("probe client");
    client.ping().await.expect("probe");
    let reply = client
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("probe only");
    assert!(reply.is_not_sent() && !reply.is_transport(), "{reply}");
    assert!(
        reply.is_http1_probe_only() && !reply.is_retryable(),
        "{reply}"
    );
    let rooms = client.get_rooms().await.expect_err("probe only");
    assert!(rooms.is_not_sent() && !rooms.is_transport(), "{rooms}");
    let search = client
        .search_nickname_history_exact(1, "secret-nickname", None)
        .await
        .expect_err("probe only");
    assert!(search.is_not_sent(), "{search}");
    assert!(!search.to_string().contains("secret-nickname"), "{search}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(requests[0].target, "/ready");
    assert!(!requests[0].has_signing_headers());
    assert_eq!(requests[0].header(&CONNECTION), Some("close"));
}

#[test]
fn builder_rejects_missing_values_and_bad_configuration() {
    let cases = [
        (
            Client::builder().bot_token("token"),
            "iris: base URL is required",
        ),
        (
            Client::builder()
                .base_url("https://iris.test")
                .bot_token("  "),
            "iris: bot token is required",
        ),
        (
            Client::builder()
                .base_url("https://iris.test")
                .bot_token("token")
                .timeout(Duration::ZERO),
            "iris: client timeout must be positive",
        ),
        (
            Client::builder()
                .base_url("https://user:secret@host.invalid")
                .bot_token("token"),
            "iris: invalid base endpoint",
        ),
    ];
    assert_rejected_builders(cases);
}

#[test]
fn builder_rejects_bad_transport_and_tls_configuration() {
    let cases = [
        (
            Client::builder()
                .base_url("https://iris.test")
                .bot_token("token"),
            "H3 CA cert file is required",
        ),
        (
            Client::builder()
                .base_url("https://iris.test")
                .bot_token("token")
                .h3_ca_cert_file("/nonexistent/ca.pem"),
            "read H3 CA cert file",
        ),
        (
            Client::builder()
                .base_url("http://127.0.0.1:9")
                .bot_token("token"),
            "h3 transport requires https base URL",
        ),
        (
            Client::builder()
                .base_url("http://example.com")
                .bot_token("token")
                .transport(TransportKind::Http1),
            "loopback",
        ),
    ];
    assert_rejected_builders(cases);
}

fn assert_rejected_builders<const N: usize>(cases: [(crate::ClientBuilder, &str); N]) {
    for (builder, expected) in cases {
        let error = builder.build().expect_err(expected);
        let message = chain_text(&error);
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

#[test]
fn builder_rejects_a_base_url_no_request_can_carry() {
    let error = Client::builder()
        .base_url("https://iris<test>.invalid")
        .bot_token("token")
        .build()
        .expect_err("host");
    assert!(
        chain_text(&error).starts_with("iris: invalid base endpoint"),
        "{error}"
    );
}

#[test]
fn http1_builder_rejects_an_out_of_range_port_before_any_ping() {
    let error = Client::builder()
        .base_url("http://127.0.0.1:99999")
        .bot_token("token")
        .transport(TransportKind::Http1)
        .build()
        .expect_err("port");
    assert!(
        error
            .to_string()
            .contains("port must be between 1 and 65535"),
        "{error}"
    );
}

#[tokio::test]
async fn builder_reports_missing_and_empty_ca_files() {
    let missing = Client::builder()
        .base_url("https://iris.test")
        .bot_token("token")
        .build()
        .expect_err("missing CA");
    assert_matches!(missing.kind(), ErrorKind::MissingH3CaCertFile, "{missing}");
    let mut empty = tempfile::NamedTempFile::new().expect("temp file");
    empty.write_all(b"").expect("write");
    let path = empty.path().to_str().expect("utf-8 path").to_owned();
    let error = Client::builder()
        .base_url("https://iris.test")
        .bot_token("token")
        .h3_ca_cert_file(&path)
        .build()
        .expect_err("empty CA");
    assert!(
        chain_text(&error).contains("parse H3 CA cert file"),
        "{error}"
    );
}

#[test]
fn transport_names_parse_case_insensitively() {
    assert_eq!(TransportKind::parse(" H3 ").expect("h3"), TransportKind::H3);
    assert_eq!(TransportKind::parse("h3").expect("h3"), TransportKind::H3);
    assert_eq!(
        TransportKind::parse("  HTTP1 ").expect("http1"),
        TransportKind::Http1
    );
    for value in ["", "http3", "http/3", "quic", "http", "http/1.1"] {
        let error = TransportKind::parse(value).expect_err(value);
        assert!(
            chain_text(&error).contains("iris: unsupported transport"),
            "{error}"
        );
    }
    assert_eq!(
        (TransportKind::H3.as_str(), TransportKind::Http1.as_str()),
        ("h3", "http1")
    );
}

#[tokio::test]
async fn builder_trims_base_url_and_token() {
    let server = serve_protected(|turn| ready(success_for(&turn.request))).await;
    let client = server
        .builder()
        .base_url(format!(" {}/ ", server.url()))
        .bot_token(format!(" {TOKEN} "))
        .build()
        .expect("client");
    assert_eq!(client.base_url(), server.url());
    client.get_rooms().await.expect("rooms");
    let protected = server.protected();
    assert!(protected[0].signed(), "{:?}", protected[0]);
}

#[tokio::test]
async fn ping_sends_one_unsigned_ready_probe() {
    let server = serve(|_| ready(Reply::text(200, "ok"))).await;
    server.client().ping().await.expect("ready");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].target.as_str()),
        ("GET", "/ready")
    );
    assert!(!requests[0].has_signing_headers());
}

#[tokio::test]
async fn ping_status_errors_are_not_retried() {
    for (status, permanent, retryable) in [
        (202_u16, false, false),
        (404, true, false),
        (401, true, false),
        (503, false, true),
    ] {
        let server = serve(move |_| ready(Reply::text(status, "status"))).await;
        let error = server.client().ping().await.expect_err("status");
        assert_eq!(error.http_error().map(HttpError::status), Some(status));
        assert_eq!(
            (error.is_permanent(), error.is_retryable()),
            (permanent, retryable),
            "{error}"
        );
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn ping_transport_failure_is_a_transport_error() {
    let server = serve(|_| ready(Reply::Abort)).await;
    let error = server.client().ping().await.expect_err("aborted");
    assert!(error.is_transport() && error.is_retryable(), "{error}");
    let transport = error.transport_error().expect("transport error");
    assert_eq!(transport.op(), "ping");
    assert_eq!(transport.url(), format!("{}/ready", server.url()));
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn http1_ping_honors_client_timeout_deadline() {
    let server = serve(|_| std::future::pending()).await;
    let client = Client::builder()
        .base_url(server.url())
        .bot_token(TOKEN)
        .transport(TransportKind::Http1)
        .timeout(Duration::from_millis(100))
        .build()
        .expect("probe client");
    let started = std::time::Instant::now();
    let error = client.ping().await.expect_err("deadline");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(
        error.is_deadline_exceeded() && error.is_transport(),
        "{error}"
    );
}
