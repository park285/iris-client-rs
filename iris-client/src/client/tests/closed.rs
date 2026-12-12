use std::future::ready;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::Notify;

use super::peer::{authority, serve_h3};
use super::queries::media_request;
use super::support::{EPOCH, Reply, TOKEN, serve, serve_protected, success_for};
use crate::client::{Client, RoomEventsQuery, TransportKind};
use crate::error::Error;
use crate::types::{
    FileOptions, ImageOptions, QueryMemberStatsRequest, QueryRecentMessagesRequest, ReplyFile,
    ReplyMeta, ReplyPayload, TextOptions,
};

fn assert_closed(result: Result<(), Error>) {
    let error = result.expect_err("closed client");
    assert!(error.is_closed() && !error.is_retryable(), "{error}");
    assert!(error.is_not_sent() && !error.is_transport(), "{error}");
}

#[test]
fn http1_close_completes_without_a_tokio_runtime() {
    let client = Client::builder()
        .base_url("http://127.0.0.1:1")
        .bot_token(TOKEN)
        .transport(TransportKind::Http1)
        .build()
        .expect("probe client");
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut close = std::pin::pin!(client.close());
    assert!(close.as_mut().poll(&mut context).is_ready());
    let mut second = std::pin::pin!(client.close());
    assert!(second.as_mut().poll(&mut context).is_ready());
    let mut ping = std::pin::pin!(client.ping());
    let std::task::Poll::Ready(result) = ping.as_mut().poll(&mut context) else {
        panic!("closed HTTP1 probe must not start async work");
    };
    assert_closed(result);
}

#[test]
fn h3_close_recovers_when_its_cleanup_runtime_is_destroyed() {
    let ca = authority();
    let client = Client::builder()
        .base_url("https://127.0.0.1:1")
        .bot_token(TOKEN)
        .h3_ca_cert_file(&ca.ca_file)
        .build()
        .expect("h3 client");
    let first = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("first runtime");
    first.block_on(async {
        let mut close = std::pin::pin!(client.close());
        assert!(
            std::future::poll_fn(|context| std::task::Poll::Ready(close.as_mut().poll(context)))
                .await
                .is_pending()
        );
    });
    drop(first);
    let second = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("second runtime");
    second.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), client.close())
            .await
            .expect("cleanup survives runtime replacement");
        assert_closed(client.clone().ping().await);
        client.close().await;
    });
}

async fn assert_closed_reads(client: &Client) {
    assert_closed(client.ping().await);
    assert_closed(client.get_reply_status("").await.map(drop));
    assert_closed(client.get_rooms().await.map(drop));
    assert_closed(client.get_members(1).await.map(drop));
    assert_closed(
        client
            .get_members_with_profile_refresh(1, 2)
            .await
            .map(drop),
    );
    assert_closed(
        client
            .get_room_events(&RoomEventsQuery::default())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .search_nickname_history_exact(1, "name", None)
            .await
            .map(drop),
    );
}

async fn assert_closed_posts(client: &Client) {
    assert_closed(
        client
            .query_member_stats(&QueryMemberStatsRequest::new(1))
            .await
            .map(drop),
    );
    assert_closed(
        client
            .query_recent_messages(&QueryRecentMessagesRequest::new(1))
            .await
            .map(drop),
    );
    assert_closed(
        client
            .fetch_media_chunk(&media_request("message-1"))
            .await
            .map(drop),
    );
}

async fn assert_closed_replies(client: &Client) {
    let file =
        ReplyFile::new("note.txt", "text/plain", Bytes::from_static(b"hi")).expect("valid file");
    assert_closed(
        client
            .send_reply("", ReplyPayload::text("", &[]), &ReplyMeta::new())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .send_message("", "", &TextOptions::default())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .send_rich_text("", "", &TextOptions::default())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .send_image("", Bytes::new(), &ImageOptions::new())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .send_multiple_images("", &[], &ReplyMeta::new())
            .await
            .map(drop),
    );
    assert_closed(
        client
            .send_file("", &file, &FileOptions::default())
            .await
            .map(drop),
    );
}

#[tokio::test]
async fn close_blocks_every_entry_point_on_both_transports_and_clones() {
    let http1 = serve(|_| ready(Reply::text(200, "ready"))).await;
    let h3 = serve_h3(|turn| ready(success_for(&turn.request)));
    for (server, probe_only) in [(&http1, true), (&h3, false)] {
        let client = if probe_only {
            Client::builder()
                .base_url(server.url())
                .bot_token(TOKEN)
                .transport(TransportKind::Http1)
                .build()
                .expect("probe client")
        } else {
            server.client()
        };
        client.ping().await.expect("open probe");
        let cloned = client.clone();
        client.close().await;
        let before = server.requests().len();
        for client in [&client, &cloned] {
            assert_closed_reads(client).await;
            assert_closed_posts(client).await;
            assert_closed_replies(client).await;
        }
        assert_eq!(server.requests().len(), before);
        cloned.close().await;
    }
}

#[tokio::test]
async fn canceled_close_keeps_admission_closed_and_cleanup_awaitable() {
    let server = serve_h3(|turn| ready(success_for(&turn.request)));
    let client = server.client();
    client.ping().await.expect("open probe");
    {
        let close = client.close();
        tokio::pin!(close);
        assert!(
            std::future::poll_fn(|context| std::task::Poll::Ready(close.as_mut().poll(context)))
                .await
                .is_pending()
        );
    }
    assert_closed(client.clone().ping().await);
    tokio::time::timeout(std::time::Duration::from_secs(2), client.close())
        .await
        .expect("cleanup completes after first waiter cancellation");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn close_during_epoch_discovery_blocks_the_request_and_queued_call() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler_release = Arc::clone(&release);
    let server = serve(move |turn| {
        let entered = Arc::clone(&handler_entered);
        let release = Arc::clone(&handler_release);
        async move {
            assert!(turn.request.is_discovery());
            entered.notify_one();
            release.notified().await;
            Reply::epoch(EPOCH)
        }
    })
    .await;
    let client = server.client();
    let first = tokio::spawn({
        let client = client.clone();
        async move { client.get_rooms().await.map(drop) }
    });
    entered.notified().await;
    let queued = client.get_rooms();
    tokio::pin!(queued);
    assert!(
        std::future::poll_fn(|context| std::task::Poll::Ready(queued.as_mut().poll(context)))
            .await
            .is_pending()
    );
    client.close().await;
    release.notify_one();
    assert_closed(first.await.expect("first task"));
    assert_closed(queued.await.map(drop));
    assert_eq!((server.discoveries(), server.attempts()), (1, 0));
}

#[tokio::test]
async fn close_preserves_the_result_of_an_already_dispatched_http1_request() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let handler_entered = Arc::clone(&entered);
    let handler_release = Arc::clone(&release);
    let server = serve_protected(move |turn| {
        let entered = Arc::clone(&handler_entered);
        let release = Arc::clone(&handler_release);
        async move {
            entered.notify_one();
            release.notified().await;
            success_for(&turn.request)
        }
    })
    .await;
    let client = server.client();
    let request = tokio::spawn({
        let client = client.clone();
        async move { client.get_rooms().await }
    });
    entered.notified().await;
    client.close().await;
    release.notify_one();
    request
        .await
        .expect("request task")
        .expect("dispatched response remains successful");
    assert_eq!((server.discoveries(), server.attempts()), (1, 1));
}
