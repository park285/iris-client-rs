use std::future::ready;
use std::num::{NonZeroU32, NonZeroU64};

use http::Method;
use http::header::CONTENT_TYPE;

use super::support::{Reply, Server, constant, serve_protected, success_for};
use crate::client::RoomEventsQuery;
use crate::error::{ErrorKind, chain_text};
use crate::types::{MediaChunkRequest, MediaKind, ReplyState};

async fn echoing(body: &'static str) -> Server {
    constant(move || Reply::json(200, body)).await
}

#[tokio::test]
async fn rooms_and_members_decode_from_their_paths() {
    let rooms = echoing(r#"{"rooms":[{"chatId":100},{"chatId":200}]}"#).await;
    let listed = rooms.client().get_rooms().await.expect("rooms");
    let ids: Vec<i64> = listed.rooms.iter().map(|room| room.chat_id).collect();
    assert_eq!(ids, [100, 200]);
    assert_eq!(rooms.protected()[0].target, "/rooms");
    let members =
        echoing(r#"{"chatId":100,"members":[{"userId":1,"nickname":"alice"}],"totalCount":1}"#)
            .await;
    let client = members.client();
    let listed = client.get_members(100).await.expect("members");
    assert_eq!((listed.chat_id, listed.total_count), (100, 1));
    assert_eq!(listed.members[0].nickname.as_deref(), Some("alice"));
    client
        .get_members_with_profile_refresh(100, 777)
        .await
        .expect("refresh");
    client.get_members(i64::MIN).await.expect("minimum chat ID");
    client
        .get_members_with_profile_refresh(i64::MAX, i64::MIN)
        .await
        .expect("refresh with signed ID limits");
    let requests = members.protected();
    let targets: Vec<_> = requests
        .iter()
        .map(|request| request.target.as_str())
        .collect();
    assert_eq!(
        targets,
        [
            "/rooms/100/members",
            "/rooms/100/members?profileUserId=777",
            "/rooms/-9223372036854775808/members",
            "/rooms/9223372036854775807/members?profileUserId=-9223372036854775808",
        ]
    );
    assert!(requests.iter().all(super::support::Recorded::signed));
}

#[tokio::test]
async fn nickname_search_uses_canonical_query_encoding() {
    let server = echoing(r#"{"complete":true,"truncated":false,"asOfSourceLogId":165595,"durableHeadSourceLogId":165595,"matches":[{"userId":8691114094424718810,"latestNickname":"카푸카푸","history":[{"previousDisplayName":"카푸치노","currentDisplayName":"카푸카푸","sourceLogId":165595,"createdAtMs":1778226335000}]}]}"#).await;
    let client = server.client();
    client
        .search_nickname_history_exact(42, "7 days+live", NonZeroU32::new(5))
        .await
        .expect("search");
    let found = client
        .search_nickname_history_exact(42, " 카푸치노 ", NonZeroU32::new(50))
        .await
        .expect("search");
    assert!(found.complete);
    assert_eq!(found.matches[0].user_id, 8_691_114_094_424_718_810);
    assert_eq!(
        found.matches[0].history[0].previous_display_name,
        "카푸치노"
    );
    let targets: Vec<String> = server
        .protected()
        .into_iter()
        .map(|request| request.target)
        .collect();
    assert_eq!(
        targets,
        [
            "/rooms/42/nickname-history/search?limit=5&match=exact&name=7%20days%2Blive",
            "/rooms/42/nickname-history/search?limit=50&match=exact&name=%EC%B9%B4%ED%91%B8%EC%B9%98%EB%85%B8",
        ]
    );
}

#[tokio::test]
async fn recent_messages_keep_empty_filters_in_the_signed_body() {
    use crate::{MessageCursor, QueryRecentMessagesRequest};

    let server = echoing(r#"{"chatId":42,"messages":[]}"#).await;
    let client = server.client();
    let query = QueryRecentMessagesRequest::new(42);
    client
        .query_recent_messages(&query)
        .await
        .expect("unfiltered");
    let query = query
        .with_cursor(MessageCursor::After(11))
        .with_thread_id("")
        .with_chat_log_ids(vec![]);
    client
        .query_recent_messages(&query)
        .await
        .expect("empty filters");
    let query = query
        .with_cursor(MessageCursor::Before(20))
        .with_thread_id("7")
        .with_chat_log_ids(vec!["33".into()]);
    client.query_recent_messages(&query).await.expect("before");
    let requests = server.protected();
    assert!(requests.iter().all(super::support::Recorded::signed));
    assert_eq!(requests[0].json(), serde_json::json!({"chatId":42}));
    assert_eq!(
        requests[1].json(),
        serde_json::json!({"chatId":42,"afterId":11,"threadId":"","chatLogIds":[]})
    );
    assert_eq!(
        requests[2].json(),
        serde_json::json!({"chatId":42,"beforeId":20,"threadId":"7","chatLogIds":["33"]})
    );
}

#[tokio::test]
async fn room_events_query_is_sorted_and_omits_unset_filters() {
    let server = echoing("[]").await;
    let client = server.client();
    client
        .get_room_events(&RoomEventsQuery {
            chat_id: 42,
            ..RoomEventsQuery::default()
        })
        .await
        .expect("events");
    client
        .get_room_events(&RoomEventsQuery {
            chat_id: 42,
            user_id: Some(7),
            event_type: Some("member_nickname_updated".to_owned()),
            limit: NonZeroU32::new(10),
            after: NonZeroU64::new(3),
            before: None,
            descending: true,
        })
        .await
        .expect("events");
    let targets: Vec<String> = server
        .protected()
        .into_iter()
        .map(|request| request.target)
        .collect();
    assert_eq!(
        targets,
        [
            "/rooms/42/events",
            "/rooms/42/events?after=3&eventType=member_nickname_updated&limit=10&order=desc&userId=7",
        ]
    );
}

#[tokio::test]
async fn event_filters_preserve_numeric_extremes_and_escape_delimiters() {
    let server = echoing("[]").await;
    let client = server.client();
    let mut query = RoomEventsQuery {
        chat_id: i64::MIN,
        user_id: Some(i64::MAX),
        event_type: Some("발신&limit=0+%".to_owned()),
        limit: NonZeroU32::new(u32::MAX),
        after: NonZeroU64::new(1),
        before: NonZeroU64::new(u64::MAX),
        descending: true,
    };
    client.get_room_events(&query).await.expect("all filters");
    query = RoomEventsQuery {
        event_type: Some(String::new()),
        ..RoomEventsQuery::default()
    };
    client.get_room_events(&query).await.expect("empty value");
    let requests = server.protected();
    assert_eq!(
        requests[0].target,
        concat!(
            "/rooms/-9223372036854775808/events?after=1&before=18446744073709551615",
            "&eventType=%EB%B0%9C%EC%8B%A0%26limit%3D0%2B%25&limit=4294967295",
            "&order=desc&userId=9223372036854775807",
        )
    );
    assert_eq!(requests[1].target, "/rooms/0/events?eventType=");
    assert!(requests.iter().all(super::support::Recorded::signed));
}

#[tokio::test]
async fn status_ids_allow_short_segments_but_refuse_ambiguous_paths_before_dispatch() {
    let server = echoing(r#"{"requestId":"a","state":"queued","updatedAtEpochMs":1}"#).await;
    let client = server.client();
    for id in [
        "",
        " ",
        ".",
        " .. ",
        "a/b",
        "a?b",
        "a#b",
        "%61",
        "한",
        &"a".repeat(161),
    ] {
        let error = client.get_reply_status(id).await.expect_err("invalid path");
        assert!(
            matches!(error.kind(), ErrorKind::InvalidInput(_)),
            "{id:?}: {error}"
        );
    }
    assert_eq!((server.discoveries(), server.attempts()), (0, 0));
    let status = client.get_reply_status("  a  ").await.expect("status");
    assert_eq!(status.request_id, "a");
    assert_eq!((server.discoveries(), server.attempts()), (1, 1));
}

#[tokio::test]
async fn reply_status_reads_the_queried_request() {
    let server = echoing(r#"{"requestId":"req-abc","state":"completed","updatedAtEpochMs":1711600000000,"detail":"delivered"}"#).await;
    let snapshot = server
        .client()
        .get_reply_status("req-abc")
        .await
        .expect("status");
    assert_eq!(snapshot.state, ReplyState::from("completed"));
    assert_eq!(snapshot.updated_at_epoch_ms, 1_711_600_000_000);
    assert_eq!(snapshot.detail.as_deref(), Some("delivered"));
    assert_eq!(server.protected()[0].target, "/reply-status/req-abc");
    let missing = constant(|| Reply::text(404, "not found")).await;
    let error = missing
        .client()
        .get_reply_status("req-abc")
        .await
        .expect_err("404");
    assert!(chain_text(&error).contains("404"), "{error}");
}

#[tokio::test]
async fn error_messages_omit_the_request_query() {
    let failing = constant(|| Reply::text(500, "boom")).await;
    let error = failing
        .client()
        .search_nickname_history_exact(1, "secret-nickname", NonZeroU32::new(5))
        .await
        .expect_err("500");
    let text = chain_text(&error);
    assert!(!text.contains("secret-nickname"), "{text}");
    assert!(
        text.contains("/rooms/1/nickname-history/search returned 500: boom"),
        "{text}"
    );
}

pub(super) fn media_request(message_id: &str) -> MediaChunkRequest {
    MediaChunkRequest::builder()
        .message_id(message_id)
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

#[tokio::test]
async fn media_chunk_posts_a_signed_trimmed_request() {
    let server = serve_protected(|turn| ready(success_for(&turn.request))).await;
    let response = server
        .client()
        .fetch_media_chunk(&media_request("  message-1  "))
        .await
        .expect("chunk");
    assert_eq!((response.total_length, response.media_count), (2, 1));
    assert_eq!(response.chunk.as_ref(), &[0, 0xff]);
    let request = &server.protected()[0];
    assert_eq!(
        (request.method.clone(), request.target.as_str()),
        (Method::POST, "/media/chunk")
    );
    assert_eq!(request.header(&CONTENT_TYPE), Some("application/json"));
    assert!(request.signed());
    assert_eq!(
        request.json(),
        serde_json::to_value(media_request("message-1")).expect("request JSON")
    );
}

#[tokio::test]
async fn media_chunk_invalid_offsets_are_rejected_before_discovery_or_dispatch() {
    let server = serve_protected(|turn| ready(success_for(&turn.request))).await;
    let client = server.client();
    for (offset, expected) in [
        (30 * 1024 * 1024, "offset must be less than"),
        (30 * 1024 * 1024 + 1, "offset must be less than"),
        (i64::MAX, "offset plus length overflows int64"),
    ] {
        let mut request = media_request("message-1");
        request.offset = offset;
        let error = client
            .fetch_media_chunk(&request)
            .await
            .expect_err("invalid offset");
        let message = chain_text(&error);
        assert!(message.contains(expected), "{message}");
    }
    assert!(server.requests().is_empty());
}
