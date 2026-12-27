use std::future::ready;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::Method;
use http::header::{CONTENT_TYPE, LOCATION};
use tokio::sync::{Barrier, Notify};
use tokio::task::JoinSet;

use super::peer::serve_h3;
use super::support::{
    ACCEPTED, EPOCH, EPOCH_MISMATCH, NEXT_EPOCH, Recorded, Reply, Server, Turn, serve,
    serve_protected, success_for,
};
use crate::client::request;
use crate::client::{Client, PATH_REPLY};
use crate::error::{Error, HttpError};
use crate::hmac::IRIS_NONCE;
use crate::types::{
    FileOptions, ImageOptions, MediaChunkRequest, MediaKind, QueryRecentMessagesRequest, ReplyFile,
    ReplyMeta, TextOptions,
};

type Answer = fn() -> Reply;
type TurnAnswer = fn(&Turn) -> Reply;

fn epoch_document() -> String {
    format!(r#"{{"epoch":"{EPOCH}"}}"#)
}

fn padded(length: usize) -> String {
    let document = epoch_document();
    let padding = " ".repeat(length - document.len());
    format!("{document}{padding}")
}

fn keyed(id: &str) -> TextOptions {
    TextOptions::new()
        .with_client_request_id(crate::ClientRequestId::new(id).expect("valid client id"))
}

async fn discovering(answer: Answer) -> Server {
    serve(move |turn: Turn| async move {
        if turn.request.is_discovery() {
            answer()
        } else {
            success_for(&turn.request)
        }
    })
    .await
}

fn assert_bare_discovery(request: &Recorded) {
    assert_eq!(request.method, Method::GET);
    assert_eq!(request.target, "/auth/epoch");
    assert!(request.body.is_empty() && !request.has_signing_headers());
}

static VALID_BOOTSTRAP: [Answer; 2] = [|| Reply::epoch(EPOCH), || Reply::json(200, padded(1024))];

static INVALID_BOOTSTRAP: [Answer; 12] = [
    || Reply::json(200, padded(1025)),
    || Reply::json(404, "{}"),
    || Reply::json(202, epoch_document()),
    || Reply::epoch(&EPOCH.to_uppercase()),
    || Reply::epoch(&EPOCH[..31]),
    || Reply::epoch(&"g".repeat(32)),
    || Reply::json(200, "{}"),
    || Reply::json(200, "null"),
    || Reply::json(200, r#"{"epoch":123}"#),
    || Reply::json(200, format!(r#"{{"epoch":"{EPOCH}","epoch":"{EPOCH}"}}"#)),
    || Reply::json(200, format!("{}{{}}", epoch_document())),
    || Reply::json(200, format!("{}x", epoch_document())),
];

#[tokio::test]
async fn bootstrap_caches_a_canonical_epoch() {
    for answer in VALID_BOOTSTRAP {
        let server = discovering(answer).await;
        let client = server.client();
        client
            .send_message("room-a", "hello", &TextOptions::default())
            .await
            .expect("valid epoch");
        client.get_rooms().await.expect("cached epoch");
        assert_eq!((server.discoveries(), server.attempts()), (1, 2));
        assert_bare_discovery(&server.requests()[0]);
    }
}

#[tokio::test]
async fn bootstrap_rejects_non_canonical_epoch_documents() {
    for (index, answer) in INVALID_BOOTSTRAP.into_iter().enumerate() {
        let server = discovering(answer).await;
        let error = server
            .client()
            .send_message("room-a", "hello", &TextOptions::default())
            .await
            .expect_err("invalid epoch");
        assert!(
            error.is_not_sent() && !error.is_transport(),
            "case {index}: {error}"
        );
        assert_eq!(
            (server.discoveries(), server.attempts()),
            (1, 0),
            "case {index}"
        );
        assert_bare_discovery(&server.requests()[0]);
    }
}

#[derive(Clone, Copy, Debug)]
enum Call {
    Rooms,
    Text,
    KeyedText,
    Query,
    Media,
    Image,
    Images,
    File,
}

const CALLS: [Call; 8] = [
    Call::Rooms,
    Call::Text,
    Call::KeyedText,
    Call::Query,
    Call::Media,
    Call::Image,
    Call::Images,
    Call::File,
];

fn media_request() -> MediaChunkRequest {
    MediaChunkRequest::builder()
        .message_id("message-1")
        .source_generation_id(0)
        .raw_source_log_id(18)
        .source_log_id(19)
        .chat_id("9223372036854775807")
        .chat_log_id("9223372036854775806")
        .kind(MediaKind::Image)
        .media_index(0)
        .offset(0)
        .length(512 * 1024)
        .build()
        .expect("media request")
}

async fn read(client: &Client, call: Call) -> Result<(), Error> {
    let query = QueryRecentMessagesRequest::new(42);
    match call {
        Call::Query => client.query_recent_messages(&query).await.map(drop),
        Call::Media => client.fetch_media_chunk(&media_request()).await.map(drop),
        _ => client.get_rooms().await.map(drop),
    }
}

async fn upload(client: &Client, call: Call) -> Result<(), Error> {
    let first = Bytes::from_static(b"\x89PNG\r\n\x1a\nfirst");
    let second = Bytes::from_static(b"\x89PNG\r\n\x1a\nsecond");
    let file = ReplyFile::new("fixture.txt", "text/plain", Bytes::from_static(b"fixture"))
        .expect("fixture file");
    match call {
        Call::Image => client
            .send_image(
                "room-a",
                first,
                &ImageOptions::new().with_client_request_id(
                    crate::ClientRequestId::new("epoch-image-id").expect("valid client id"),
                ),
            )
            .await
            .map(drop),
        Call::Images => client
            .send_multiple_images(
                "room-a",
                &[first, second],
                &ReplyMeta::new().with_client_request_id(
                    crate::ClientRequestId::new("epoch-images-id").expect("valid client id"),
                ),
            )
            .await
            .map(drop),
        _ => client
            .send_file(
                "room-a",
                &file,
                &FileOptions::new().with_client_request_id(
                    crate::ClientRequestId::new("epoch-file-id").expect("valid client id"),
                ),
            )
            .await
            .map(drop),
    }
}

async fn invoke(client: &Client, call: Call) -> Result<(), Error> {
    match call {
        Call::Rooms | Call::Query | Call::Media => read(client, call).await,
        Call::Text => client
            .send_message("room-a", "hello", &TextOptions::default())
            .await
            .map(drop),
        Call::KeyedText => client
            .send_message("room-a", "hello", &keyed("epoch-reply-id"))
            .await
            .map(drop),
        Call::Image | Call::Images | Call::File => upload(client, call).await,
    }
}

async fn rotating(second_discovery: Answer) -> Server {
    serve(move |turn: Turn| async move {
        if turn.request.is_discovery() {
            return if turn.discovery == 1 {
                Reply::epoch(EPOCH)
            } else {
                second_discovery()
            };
        }
        if turn.request.epoch() == Some(EPOCH) {
            Reply::json(401, EPOCH_MISMATCH)
        } else {
            success_for(&turn.request)
        }
    })
    .await
}

#[tokio::test]
async fn refresh_replays_every_protected_body_under_the_next_epoch() {
    for call in CALLS {
        let server = rotating(|| Reply::epoch(NEXT_EPOCH)).await;
        if let Err(error) = invoke(&server.client(), call).await {
            panic!("{call:?}: {error}");
        }
        let protected = server.protected();
        assert_eq!((server.discoveries(), protected.len()), (2, 2), "{call:?}");
        let (first, second) = (&protected[0], &protected[1]);
        assert_eq!(first.body, second.body);
        assert_eq!(
            first.headers.get(CONTENT_TYPE),
            second.headers.get(CONTENT_TYPE)
        );
        assert_ne!(first.header(&IRIS_NONCE), second.header(&IRIS_NONCE));
        assert!(first.signed_under("", EPOCH));
        assert!(second.signed_under("", NEXT_EPOCH));
    }
}

#[tokio::test]
async fn failed_refresh_is_not_sent_for_every_call() {
    for call in CALLS {
        let server = rotating(|| Reply::json(200, "{}")).await;
        let error = invoke(&server.client(), call)
            .await
            .expect_err("refresh fails");
        assert!(
            error.is_not_sent() && !error.is_transport(),
            "{call:?}: {error}"
        );
        assert_eq!(
            (server.discoveries(), server.attempts()),
            (2, 1),
            "{call:?}"
        );
    }
}

async fn answering(answer: TurnAnswer) -> Server {
    serve_protected(move |turn| ready(answer(&turn))).await
}

async fn keyed_send(server: &Server) -> Result<(), Error> {
    server
        .client()
        .send_message("room-a", "hello", &keyed("epoch-id"))
        .await
        .map(drop)
}

static NOT_A_MISMATCH: [TurnAnswer; 7] = [
    |_| Reply::json(401, r#"{"message":"unauthorized"}"#),
    |_| Reply::json(401, r#"{"code":"OTHER"}"#),
    |_| Reply::json(401, r#"{"code":" AUTH_EPOCH_MISMATCH "}"#),
    |_| Reply::json(503, EPOCH_MISMATCH),
    |_| {
        Reply::json(
            401,
            r#"{"code":"AUTH_EPOCH_MISMATCH","code":"AUTH_EPOCH_MISMATCH"}"#,
        )
    },
    |_| Reply::json(401, format!("{EPOCH_MISMATCH}{{}}")),
    |_| Reply::json(401, format!("{EPOCH_MISMATCH}{}", " ".repeat(65_536))),
];

#[tokio::test]
async fn refresh_requires_an_exact_mismatch_answer() {
    for (index, answer) in NOT_A_MISMATCH.into_iter().enumerate() {
        let server = answering(answer).await;
        assert!(keyed_send(&server).await.is_err(), "case {index}");
        assert_eq!(
            (server.attempts(), server.discoveries()),
            (1, 1),
            "case {index}"
        );
    }
}

#[tokio::test]
async fn repeated_restart_refreshes_once_and_forgets_the_epoch() {
    let server = answering(|_| Reply::json(401, EPOCH_MISMATCH)).await;
    let client = server.client();
    assert!(client.get_rooms().await.is_err());
    assert_eq!((server.attempts(), server.discoveries()), (2, 2));
    assert!(client.clone().get_rooms().await.is_err());
    assert!(server.requests()[4].is_discovery());
    assert_eq!(server.discoveries(), 4);
}

async fn stale_after_rotation(turn: Turn, barrier: Arc<Barrier>, rotated: bool) -> Reply {
    if turn.request.is_discovery() {
        return Reply::epoch(if rotated { NEXT_EPOCH } else { EPOCH });
    }
    if rotated && turn.request.epoch() == Some(EPOCH) {
        barrier.wait().await;
        return Reply::json(401, EPOCH_MISMATCH);
    }
    success_for(&turn.request)
}

#[tokio::test]
async fn concurrent_stale_requests_share_one_refresh() {
    let barrier = Arc::new(Barrier::new(12));
    let rotated = Arc::new(AtomicBool::new(false));
    let switch = Arc::clone(&rotated);
    let server = serve(move |turn: Turn| {
        stale_after_rotation(turn, Arc::clone(&barrier), switch.load(Ordering::SeqCst))
    })
    .await;
    let client = server.client();
    client.get_rooms().await.expect("warm epoch");
    rotated.store(true, Ordering::SeqCst);
    let mut calls = JoinSet::new();
    for _ in 0..12 {
        let client = client.clone();
        calls.spawn(async move { client.get_rooms().await.map(drop) });
    }
    for outcome in calls.join_all().await {
        outcome.expect("refreshed");
    }
    assert_eq!(server.discoveries(), 2);
    let stale = server
        .protected()
        .iter()
        .filter(|request| request.epoch() == Some(EPOCH))
        .count();
    assert_eq!(stale, 13);
}

#[tokio::test]
async fn refresh_honors_the_original_deadline() {
    let server = serve(|turn: Turn| async move {
        match (turn.request.is_discovery(), turn.discovery) {
            (true, 1) => Reply::epoch(EPOCH),
            (true, _) => std::future::pending().await,
            (false, _) => Reply::json(401, EPOCH_MISMATCH),
        }
    })
    .await;
    let client = server
        .builder()
        .timeout(Duration::from_millis(300))
        .build()
        .expect("client");
    let started = Instant::now();
    let error = client.get_rooms().await.expect_err("deadline");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(error.is_not_sent() && !error.is_transport(), "{error}");
    assert!(error.is_deadline_exceeded(), "{error}");
    assert_eq!((server.discoveries(), server.attempts()), (2, 1));
}

fn redirecting_discovery(turn: &Turn, location: &str) -> Reply {
    if turn.request.is_discovery() {
        Reply::text(302, "").header(LOCATION, location)
    } else {
        success_for(&turn.request)
    }
}

#[tokio::test]
async fn discovery_redirect_cannot_cross_the_trust_boundary() {
    let other = serve(|turn: Turn| async move { success_for(&turn.request) }).await;
    let location = format!("{}/auth/epoch", other.url());
    let origin = serve(move |turn: Turn| ready(redirecting_discovery(&turn, &location))).await;
    let error = origin
        .client()
        .get_rooms()
        .await
        .expect_err("redirect refused");
    assert!(error.is_not_sent() && !error.is_transport(), "{error}");
    assert_eq!(other.requests().len(), 0);
}

#[tokio::test]
async fn discovery_keeps_the_deployment_prefix() {
    let server = discovering(|| Reply::epoch(EPOCH)).await;
    let client = server
        .builder()
        .base_url(format!("{}/tenant/iris/", server.url()))
        .build()
        .expect("client");
    client.get_rooms().await.expect("rooms");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/tenant/iris/auth/epoch");
    assert_eq!(requests[1].target, "/tenant/iris/rooms");
    assert!(requests[1].signed_under("/tenant/iris", EPOCH));
}

#[tokio::test]
async fn an_unbounded_timeout_does_not_overflow_the_clock() {
    let server = discovering(|| Reply::epoch(EPOCH)).await;
    let client = server
        .builder()
        .timeout(Duration::MAX)
        .build()
        .expect("client");
    client.get_rooms().await.expect("rooms");
}

static BOOTSTRAP_FAILURES: [(Answer, bool); 8] = [
    (|| Reply::json(503, "{}"), true),
    (|| Reply::json(429, "{}"), true),
    (|| Reply::Abort, true),
    (|| Reply::json(200, r#"{"epoch":"#).failing(), true),
    (|| Reply::json(401, "{}"), false),
    (|| Reply::json(401, EPOCH_MISMATCH), false),
    (|| Reply::json(404, "{}"), false),
    (|| Reply::json(200, "{}"), false),
];

#[tokio::test]
async fn bootstrap_failure_keeps_caller_retry_classification() {
    for (index, (answer, retryable)) in BOOTSTRAP_FAILURES.into_iter().enumerate() {
        let server = discovering(answer).await;
        let error = keyed_send(&server).await.expect_err("bootstrap fails");
        assert!(
            error.is_not_sent() && !error.is_transport(),
            "case {index}: {error}"
        );
        assert_eq!(error.is_retryable(), retryable, "case {index}: {error}");
        assert_eq!(
            (server.discoveries(), server.attempts()),
            (1, 0),
            "case {index}"
        );
    }
}

#[tokio::test]
async fn bootstrap_deadline_is_retryable_and_not_sent() {
    let server = serve(|_| std::future::pending()).await;
    let client = server
        .builder()
        .timeout(Duration::from_millis(200))
        .build()
        .expect("client");
    let error = client.get_rooms().await.expect_err("deadline");
    assert!(
        error.is_not_sent() && error.is_retryable() && !error.is_transport(),
        "{error}"
    );
    assert_eq!((server.discoveries(), server.attempts()), (1, 0));
}

static REFRESH_FAILURES: [Answer; 4] = [
    || Reply::json(503, "{}"),
    || Reply::json(401, "{}"),
    || Reply::json(200, "{}"),
    || Reply::Abort,
];

#[tokio::test]
async fn refresh_failure_is_not_sent() {
    for (index, failure) in REFRESH_FAILURES.into_iter().enumerate() {
        let server = rotating(failure).await;
        let error = keyed_send(&server).await.expect_err("refresh fails");
        assert!(
            error.is_not_sent() && !error.is_transport(),
            "case {index}: {error}"
        );
        assert_eq!(
            (server.discoveries(), server.attempts()),
            (2, 1),
            "case {index}"
        );
    }
}

#[tokio::test]
async fn repeated_mismatch_keeps_retry_classification() {
    let server = serve(|turn: Turn| async move {
        if turn.request.is_discovery() {
            Reply::epoch(&format!("{:032x}", turn.discovery))
        } else {
            Reply::json(401, EPOCH_MISMATCH)
        }
    })
    .await;
    let client = server.client();
    let error = client
        .send_message("room-a", "hello", &TextOptions::default())
        .await
        .expect_err("mismatch");
    assert_eq!((server.discoveries(), server.attempts()), (2, 2));
    assert!(error.is_not_sent() && error.is_retryable(), "{error}");
    assert!(
        !error.is_transport() && !error.is_permanent() && !error.is_auth_failed(),
        "{error}"
    );
    assert_eq!(error.http_error().map(HttpError::status), Some(401));
    assert_eq!(error.http_error_code(), Some("AUTH_EPOCH_MISMATCH"));
}

async fn delayed_mismatch(turn: Turn, entered: Arc<Notify>, release: Arc<Notify>) -> Reply {
    if turn.request.is_discovery() {
        return Reply::epoch(if turn.discovery == 1 {
            EPOCH
        } else {
            NEXT_EPOCH
        });
    }
    if turn.request.epoch() != Some(EPOCH) {
        return success_for(&turn.request);
    }
    if turn.attempt == 1 {
        entered.notify_one();
        release.notified().await;
    }
    Reply::json(401, EPOCH_MISMATCH)
}

#[tokio::test]
async fn late_epoch_error_cannot_evict_the_refreshed_value() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let slow = Arc::clone(&entered);
    let resume = Arc::clone(&release);
    let server =
        serve(move |turn| delayed_mismatch(turn, Arc::clone(&slow), Arc::clone(&resume))).await;
    let client = server.client();
    let first = client.clone();
    let late = tokio::spawn(async move { first.get_rooms().await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .expect("first request reached peer");
    client.get_rooms().await.expect("refresh and store");
    release.notify_one();
    late.await.expect("join").expect("use new epoch");
    assert_eq!((server.discoveries(), server.attempts()), (2, 4));
}

#[tokio::test]
async fn deadline_after_signing_prevents_dispatch() {
    let server = serve_h3(|turn| {
        ready(if turn.request.is_discovery() {
            Reply::epoch(EPOCH)
        } else {
            success_for(&turn.request)
        })
    });
    let client = server.client();
    let call = request::Call::json(PATH_REPLY, &"outgoing", false, 0).expect("prepare");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let signed = client.inner.sign(&call, deadline).await.expect("sign");
    tokio::time::pause();
    tokio::time::advance(deadline - tokio::time::Instant::now()).await;
    assert_eq!(tokio::time::Instant::now(), deadline);
    let Err(error) = client.inner.execute(signed).await else {
        panic!("dispatched an expired request");
    };
    assert!(error.is_deadline_exceeded(), "{error}");
    assert!(
        error.is_not_sent() && error.is_retryable() && !error.is_transport(),
        "{error}"
    );
    assert_eq!((server.discoveries(), server.attempts()), (1, 0));
}

#[tokio::test]
async fn close_after_signing_refuses_dispatch_on_a_clone() {
    let server = discovering(|| Reply::epoch(EPOCH)).await;
    let client = server.client();
    let call = request::Call::json(PATH_REPLY, &"outgoing", false, 0).expect("prepare");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let signed = client.inner.sign(&call, deadline).await.expect("sign");
    client.clone().close().await;
    let Err(error) = client.inner.execute(signed).await else {
        panic!("closed client dispatched signed request");
    };
    assert!(error.is_closed() && error.is_not_sent() && !error.is_retryable());
    assert_eq!((server.discoveries(), server.attempts()), (1, 0));
}

#[tokio::test]
async fn unrelated_refusal_preserves_the_cached_epoch() {
    for answer in NOT_A_MISMATCH {
        let server = answering(answer).await;
        let client = server.client();
        assert!(client.get_rooms().await.is_err());
        assert!(client.get_rooms().await.is_err());
        assert_eq!((server.discoveries(), server.attempts()), (1, 2));
    }
}

async fn held_mismatch(turn: Turn, entered: Arc<Notify>, resume: Arc<Notify>) -> Reply {
    if turn.request.is_discovery() {
        return Reply::epoch(EPOCH);
    }
    entered.notify_one();
    resume.notified().await;
    Reply::json(401, EPOCH_MISMATCH)
}

#[tokio::test]
async fn close_while_waiting_for_a_mismatch_prevents_rediscovery() {
    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered = Arc::clone(&reached);
    let resume = Arc::clone(&release);
    let server =
        serve(move |turn| held_mismatch(turn, Arc::clone(&entered), Arc::clone(&resume))).await;
    let client = server.client();
    let sender = client.clone();
    let task = tokio::spawn(async move {
        sender
            .send_message("room-a", "hello", &keyed("epoch-id"))
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), reached.notified())
        .await
        .expect("first dispatch");
    client.close().await;
    release.notify_one();
    let error = task
        .await
        .expect("join")
        .expect_err("closed before refresh");
    assert!(error.is_closed() && error.is_not_sent() && !error.is_retryable());
    assert_eq!((server.discoveries(), server.attempts()), (1, 1));
}

fn alternating_conflicts(turn: &Turn) -> Reply {
    if turn.request.is_discovery() {
        return Reply::epoch(&format!("{:032x}", turn.discovery));
    }
    match turn.attempt {
        1 | 3 | 5 => Reply::json(401, EPOCH_MISMATCH),
        2 | 4 => Reply::json(409, r#"{"code":"CLIENT_REQUEST_ID_FAILED"}"#),
        6 => Reply::json(202, ACCEPTED),
        _ => panic!("unexpected extra attempt"),
    }
}

#[tokio::test]
async fn h3_refresh_and_reissue_have_separate_budgets() {
    let server = serve_h3(|turn| ready(alternating_conflicts(&turn)));
    let client = server.client();
    let sender = &client;
    crate::send_with_reissue(
        " epoch-id ",
        crate::reissued_client_request_id,
        Error::is_reissuable_reply,
        |id, _| async move { sender.send_message("room-a", "hello", &keyed(&id)).await },
    )
    .await
    .expect("accepted after the last refresh");
    assert_eq!((server.discoveries(), server.attempts()), (4, 6));
    let requests = server.protected();
    for (index, id) in ["epoch-id", "epoch-id:r1", "epoch-id:r2"]
        .iter()
        .enumerate()
    {
        let first = &requests[2 * index];
        let second = &requests[2 * index + 1];
        assert_eq!(first.body, second.body);
        assert_eq!(first.json()["clientRequestId"], *id);
        assert!(first.signed_under("", &format!("{:032x}", index + 1)));
        assert!(second.signed_under("", &format!("{:032x}", index + 2)));
    }
    client.close().await;
}
