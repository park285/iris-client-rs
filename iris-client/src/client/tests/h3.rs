use std::future::ready;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use iris_h3::CanonicalIp;

use super::peer::{authority, serve_h3};
use super::support::{
    EPOCH, EPOCH_MISMATCH, NEXT_EPOCH, Reply, Server, TOKEN, Turn, multipart, success_for,
};
use crate::client::Client;
use crate::error::{Error, ErrorKind, TransportError, chain_text};
use crate::transport::{DialGuard, GuardError, GuardFuture};
use crate::types::{ReplyMeta, TextOptions};

#[derive(Clone, Default)]
struct Recording {
    seen: Arc<Mutex<Vec<IpAddr>>>,
    deny: bool,
}

impl Recording {
    fn denying() -> Self {
        Self {
            deny: true,
            ..Self::default()
        }
    }

    fn seen(&self) -> Vec<IpAddr> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl DialGuard for Recording {
    fn check(&self, ip: CanonicalIp) -> GuardFuture<'_> {
        let address = ip.as_ip();
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(address);
        let outcome: Result<(), GuardError> = if !self.deny && address.is_loopback() {
            Ok(())
        } else {
            Err("blocked".into())
        };
        Box::pin(ready(outcome))
    }
}

struct Stalled;

impl DialGuard for Stalled {
    fn check(&self, _: CanonicalIp) -> GuardFuture<'_> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn a_guard_past_the_deadline_classifies_ping_and_reply_errors() {
    let ca = authority();
    let client = Client::builder()
        .base_url("https://localhost:443")
        .bot_token(TOKEN)
        .h3_ca_cert_file(&ca.ca_file)
        .timeout(Duration::from_millis(300))
        .h3_dial_guard(Stalled)
        .build()
        .expect("client");
    let ping = client.ping().await.expect_err("ping deadline");
    assert!(
        ping.is_transport() && !ping.is_not_sent() && ping.is_deadline_exceeded(),
        "{ping}"
    );
    let options = TextOptions::new().with_client_request_id(
        crate::ClientRequestId::new("chatbotrs:log-43:reply-v1").expect("valid client id"),
    );
    let reply = client
        .send_message("room-a", "hello", &options)
        .await
        .expect_err("reply deadline");
    assert!(
        reply.is_not_sent()
            && !reply.is_transport()
            && reply.is_deadline_exceeded()
            && reply.is_retryable(),
        "{reply}"
    );
}

#[derive(Default)]
struct FirstDialOnly(AtomicBool);

impl DialGuard for FirstDialOnly {
    fn check(&self, ip: CanonicalIp) -> GuardFuture<'_> {
        if self.0.swap(true, Ordering::SeqCst) {
            return Box::pin(std::future::pending());
        }
        let outcome: Result<(), GuardError> = if ip.as_ip().is_loopback() {
            Ok(())
        } else {
            Err("blocked".into())
        };
        Box::pin(ready(outcome))
    }
}

#[tokio::test]
async fn a_redial_past_a_stalled_guard_with_a_cached_epoch_is_an_unknown_outcome() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            success_for(&turn.request)
        })
    });
    let client = server
        .builder()
        .timeout(Duration::from_secs(2))
        .h3_dial_guard(FirstDialOnly::default())
        .build()
        .expect("client");
    client
        .get_rooms()
        .await
        .expect("first call caches the epoch");
    server.close_connections();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let error = client.get_rooms().await.expect_err("guard stalls");
    assert!(error.is_transport() && !error.is_not_sent(), "{error}");
    assert_eq!((server.discoveries(), server.connections()), (1, 1));
}

fn ready_server() -> Server {
    serve_h3(|_| ready(Reply::text(200, "ok")))
}

#[tokio::test]
async fn ping_reaches_a_local_h3_server_through_the_guard() {
    let server = ready_server();
    let guard = Recording::default();
    let client = server
        .builder()
        .h3_dial_guard(guard.clone())
        .build()
        .expect("client");
    client.ping().await.expect("ping");
    assert_eq!(guard.seen(), [IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].target.as_str()),
        ("GET", "/ready")
    );
    assert!(!requests[0].has_signing_headers());
}

#[tokio::test]
async fn typed_h3_response_uses_the_json_frame_not_the_declared_length() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            let body = format!(
                r#"{{"padding":"{}","rooms":[{{"chatId":42}}]}}"#,
                "x".repeat(128 << 10)
            );
            let length = match turn.attempt {
                1 => body.len().to_string(),
                2 => "1".to_owned(),
                _ => "16777217".to_owned(),
            };
            Reply::json(200, body).header(http::header::CONTENT_LENGTH, &length)
        })
    });
    let client = server.client();
    for _ in 0..3 {
        let rooms = client.get_rooms().await.expect("typed response");
        assert_eq!(rooms.rooms[0].chat_id, 42);
    }
}

#[tokio::test]
async fn large_h3_media_is_bounded_by_the_request_not_the_header() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            let length = 512 * 1024 + usize::from(turn.attempt == 3);
            let data = Bytes::from(vec![7; length]);
            let metadata = format!(
                r#"{{"totalLength":{length},"mimeType":"image/png","sha256":"{}","eof":true,"mediaCount":1}}"#,
                crate::hmac::sha256_hex(&data)
            );
            let reply = Reply::text(200, data)
                .header(http::header::CONTENT_TYPE, "application/octet-stream")
                .header(http::HeaderName::from_static("x-iris-media"), &metadata);
            match turn.attempt {
                1 => reply.header(http::header::CONTENT_LENGTH, "524288"),
                2 => reply.header(http::header::CONTENT_LENGTH, "18446744073709551615"),
                _ => reply.header(http::header::CONTENT_LENGTH, "1"),
            }
        })
    });
    let client = server.client();
    let request = super::queries::media_request("message-1");
    let result = client.fetch_media_chunk(&request).await.unwrap();
    assert_eq!(result.chunk.len(), 512 * 1024);
    assert!(result.chunk.iter().all(|&byte| byte == 7));
    let mismatch = client.fetch_media_chunk(&request).await.unwrap_err();
    assert!(chain_text(&mismatch).contains("Content-Length"));
    let oversized = client.fetch_media_chunk(&request).await.unwrap_err();
    assert!(oversized.is_response_too_large());
    assert_eq!(server.attempts(), 3);
}

#[tokio::test]
async fn media_content_length_must_match_the_bytes_received_over_h3() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            let reply = success_for(&turn.request);
            match turn.attempt {
                1 => reply.header(http::header::CONTENT_LENGTH, "3"),
                2 => reply.header(http::header::CONTENT_LENGTH, "1"),
                3 => reply.header(http::header::CONTENT_LENGTH, "2"),
                _ => reply,
            }
        })
    });
    let client = server.client();
    let request = super::queries::media_request("message-1");
    for _ in 0..2 {
        let error = client
            .fetch_media_chunk(&request)
            .await
            .expect_err("wrong length");
        assert!(chain_text(&error).contains("Content-Length"), "{error}");
    }
    for _ in 0..2 {
        let chunk = client
            .fetch_media_chunk(&request)
            .await
            .expect("complete body");
        assert_eq!(chunk.chunk.as_ref(), [0, 255]);
        assert!(chunk.eof);
    }
    assert_eq!(server.attempts(), 4);
}

fn rotating_h3(turn: &Turn) -> Reply {
    if turn.request.is_discovery() {
        return Reply::epoch(if turn.discovery == 1 {
            EPOCH
        } else {
            NEXT_EPOCH
        });
    }
    if turn.attempt == 1 {
        return Reply::json(401, EPOCH_MISMATCH);
    }
    success_for(&turn.request)
}

#[tokio::test]
async fn epoch_refresh_resigns_over_h3() {
    let server = serve_h3(|turn| ready(rotating_h3(&turn)));
    let options = TextOptions::new().with_client_request_id(
        crate::ClientRequestId::new("h3-epoch-id").expect("valid client id"),
    );
    server
        .client()
        .send_message("room-a", "hello", &options)
        .await
        .expect("accepted");
    assert_eq!((server.discoveries(), server.attempts()), (2, 2));
    let protected = server.protected();
    assert!(protected[0].signed_under("", EPOCH));
    assert!(protected[1].signed_under("", NEXT_EPOCH));
    for request in &protected {
        assert_eq!(request.json()["clientRequestId"], "h3-epoch-id");
    }
}

#[tokio::test]
async fn full_image_batch_replays_the_signed_body_over_h3() {
    let server = serve_h3(|turn| ready(rotating_h3(&turn)));
    let images: [_; 8] = std::array::from_fn(|index| {
        let mut data = vec![0; 4096 + index];
        data[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        Bytes::from(data)
    });
    server
        .client()
        .send_multiple_images(
            "room-a",
            &images,
            &ReplyMeta::new().with_client_request_id(
                crate::ClientRequestId::new("h3-images-id").expect("valid client id"),
            ),
        )
        .await
        .expect("accepted");
    assert_eq!((server.discoveries(), server.attempts()), (2, 2));
    let requests = server.protected();
    let (first, second) = (&requests[0], &requests[1]);
    assert!(first.signed_under("", EPOCH));
    assert!(second.signed_under("", NEXT_EPOCH));
    assert_eq!(first.body, second.body);
    assert_eq!(
        first.headers[http::header::CONTENT_TYPE],
        second.headers[http::header::CONTENT_TYPE]
    );
    for request in &requests {
        assert_eq!(
            request.headers[http::header::CONTENT_LENGTH],
            request.body.len().to_string()
        );
    }
    let parts = multipart(first);
    assert_eq!(parts[0].json()["clientRequestId"], "h3-images-id");
    assert!(
        parts[1..]
            .iter()
            .map(|part| part.body)
            .eq(images.iter().map(Bytes::as_ref))
    );
}

#[tokio::test]
async fn guard_denial_is_not_sent_and_not_retried() {
    let ca = authority();
    let guard = Recording::denying();
    let client = Client::builder()
        .base_url("https://localhost:443")
        .bot_token(TOKEN)
        .h3_ca_cert_file(&ca.ca_file)
        .h3_dial_guard(guard.clone())
        .build()
        .expect("client");
    let options = TextOptions::new().with_client_request_id(
        crate::ClientRequestId::new("chatbotrs:log-42:reply-v1").expect("valid client id"),
    );
    let error = client
        .send_message("room-a", "hello", &options)
        .await
        .expect_err("denied");
    assert!(
        error.is_not_sent() && error.is_h3_egress_denied(),
        "{error}"
    );
    assert!(chain_text(&error).contains("blocked"), "{error}");
    assert!(!error.is_transport() && !error.is_retryable(), "{error}");
    let candidates: Vec<IpAddr> = iris_h3::resolve("localhost", 443, false)
        .await
        .expect("localhost")
        .iter()
        .map(SocketAddr::ip)
        .collect();
    assert_eq!(guard.seen(), candidates);
}

#[tokio::test]
async fn lookup_failure_is_not_sent_with_and_without_guard() {
    let ca = authority();
    let guard = Recording::default();
    let guarded = Client::builder()
        .base_url("https://iris.invalid:443")
        .bot_token(TOKEN)
        .h3_ca_cert_file(&ca.ca_file)
        .h3_dial_guard(guard.clone())
        .build()
        .expect("client");
    let error = guarded.get_rooms().await.expect_err("lookup");
    assert!(
        error.is_not_sent() && chain_text(&error).contains("resolve h3 dial addr"),
        "{error}"
    );
    assert_eq!(guard.seen().len(), 0);

    let unguarded = Client::builder()
        .base_url("https://iris.invalid:443")
        .bot_token(TOKEN)
        .h3_ca_cert_file(&ca.ca_file)
        .build()
        .expect("client");
    let error = unguarded.get_rooms().await.expect_err("lookup");
    assert!(
        error.is_not_sent() && chain_text(&error).contains("resolve h3 dial addr"),
        "{error}"
    );
}

#[tokio::test]
async fn unspecified_addresses_are_rejected_before_the_guard() {
    let ca = authority();
    for base in ["https://0.0.0.0:443", "https://[::]:443"] {
        let guard = Recording::default();
        let client = Client::builder()
            .base_url(base)
            .bot_token(TOKEN)
            .h3_ca_cert_file(&ca.ca_file)
            .h3_dial_guard(guard.clone())
            .build()
            .expect("client");
        let error = client.get_rooms().await.expect_err("unspecified");
        assert!(
            error.is_not_sent() && error.is_h3_egress_denied(),
            "{error}"
        );
        assert_eq!(guard.seen().len(), 0, "{base}");
    }
}

#[tokio::test]
async fn delayed_h3_fin_within_drain_budget_succeeds() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            Reply::json(
                200,
                r#"{"requestId":"r1","state":"queued","updatedAtEpochMs":1}"#,
            )
            .delayed_fin()
        })
    });
    let status = server
        .client()
        .get_reply_status("r1")
        .await
        .expect("delayed h3 fin succeeds");
    assert_eq!(status.state, crate::types::ReplyState::Queued);
}

#[tokio::test]
async fn stalled_h3_response_drain_is_time_bounded() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            Reply::json(
                200,
                r#"{"requestId":"r1","state":"queued","updatedAtEpochMs":1}"#,
            )
            .stalled()
        })
    });
    let started = Instant::now();
    let error = server
        .client()
        .get_reply_status("r1")
        .await
        .expect_err("drain timeout");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        matches!(
            error
                .transport_error()
                .and_then(TransportError::cause)
                .map(Error::kind),
            Some(ErrorKind::ResponseDrainTimeout)
        ) && error.is_transport(),
        "{error}"
    );
}

#[tokio::test]
async fn connection_is_reused_until_close_and_refused_after() {
    let server = ready_server();
    let client = server.client();
    client.ping().await.expect("first ping");
    client.ping().await.expect("second ping");
    assert_eq!(server.connections(), 1);
    client.close().await;
    let error = client.ping().await.expect_err("ping after close");
    assert!(error.is_closed() && !error.is_retryable(), "{error}");
    let reply = client
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("reply after close");
    assert!(reply.is_closed() && !reply.is_retryable(), "{reply}");
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn a_reply_after_close_is_closed_and_not_retryable() {
    let server = serve_h3(|turn: Turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            success_for(&turn.request)
        })
    });
    let client = server.client();
    let options = TextOptions::new().with_client_request_id(
        crate::ClientRequestId::new("closed-client-reply").expect("valid client id"),
    );
    client
        .send_message("room-a", "hello", &options)
        .await
        .expect("reply before close");
    client.close().await;
    let error = client
        .send_message("room-a", "hello", &options)
        .await
        .expect_err("reply after close");
    assert!(error.is_closed() && !error.is_retryable(), "{error}");
}

#[tokio::test]
async fn client_redials_after_the_peer_closes_the_connection() {
    let server = ready_server();
    let client = server.client();
    client.ping().await.expect("first ping");
    server.close_connections();
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.ping().await.expect("ping after peer close");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn request_after_goaway_redials_once() {
    let server = ready_server();
    server.go_away_after_each_request();
    let client = server.client();
    client.ping().await.expect("first ping");
    tokio::time::sleep(Duration::from_millis(100)).await;
    client.ping().await.expect("ping after GOAWAY");
    assert_eq!((server.requests().len(), server.connections()), (2, 2));
}

#[tokio::test]
async fn rejected_request_is_resent_once_on_a_fresh_connection() {
    let server = serve_h3(|turn| {
        ready(if turn.attempt == 1 {
            Reply::Reject
        } else {
            Reply::text(200, "ok")
        })
    });
    server.client().ping().await.expect("ping after rejection");
    assert_eq!((server.requests().len(), server.connections()), (2, 2));
    let refusing = serve_h3(|_| ready(Reply::Reject));
    let error = refusing.client().ping().await.expect_err("rejected twice");
    assert!(error.is_transport(), "{error}");
    assert_eq!(refusing.requests().len(), 2);
}
