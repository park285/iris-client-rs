use std::collections::BTreeMap;
use std::num::NonZeroU32;

use bytes::Bytes;
use serde_json::json;

use super::{
    MediaChunkResponse, MediaMetadata, MemberListResponse, MemberNicknameUpdatedEvent,
    MentionUserId, NicknameHistorySearchResponse, PartSpec, QueryRecentMessagesRequest,
    ReplyAcceptedResponse, ReplyFile, ReplyMention, ReplyMeta, ReplyPayload, ReplyRequest,
    ReplyState, ReplyStatusSnapshot, RoomListResponse, StatsResponse,
};
use crate::json::decode;
use crate::mime::MediaContentType;

fn text_request<'a>(
    client_request_id: Option<&'a str>,
    thread_id: Option<&'a str>,
) -> ReplyRequest<'a> {
    ReplyRequest {
        client_request_id,
        kind: "text",
        room: "room-a",
        data: "hello",
        thread_id,
        mentions: &[],
    }
}

#[test]
fn reply_request_json_omits_empty_options() {
    let cases = [
        (
            text_request(None, None),
            json!({"type": "text", "room": "room-a", "data": "hello"}),
        ),
        (
            text_request(Some("chatbotrs:log-42:reply-v1"), None),
            json!({
                "clientRequestId": "chatbotrs:log-42:reply-v1",
                "type": "text",
                "room": "room-a",
                "data": "hello",
            }),
        ),
        (
            text_request(None, Some("12345")),
            json!({
                "type": "text",
                "room": "room-a",
                "data": "hello",
                "threadId": "12345",
            }),
        ),
    ];
    for (request, expected) in cases {
        assert_eq!(serde_json::to_value(&request).expect("encode"), expected);
    }
}

#[test]
fn reply_request_json_encodes_numeric_and_text_mentions() {
    let mut request = text_request(None, None);
    request.data = "@홍길동 hello";
    let mentions = [
        ReplyMention::by_nickname(MentionUserId::Number(123_456_789), "홍길동").expect("mention"),
        ReplyMention::by_range(
            MentionUserId::Number(987_654_321),
            vec![NonZeroU32::new(1).expect("nz")],
            NonZeroU32::new(3).expect("nz"),
        )
        .expect("range"),
        ReplyMention::by_nickname(MentionUserId::Text("talk-text-id".to_owned()), "홍길동")
            .expect("text mention"),
    ];
    request.mentions = &mentions;
    assert_eq!(
        serde_json::to_string(&request).expect("encode"),
        r#"{"type":"text","room":"room-a","data":"@홍길동 hello","mentions":[{"userId":123456789,"nickname":"홍길동"},{"userId":987654321,"at":[1],"len":3},{"userId":"talk-text-id","nickname":"홍길동"}]}"#
    );
}

#[test]
fn reply_mention_rejects_invalid_combinations_at_construction() {
    let at = vec![NonZeroU32::new(1).expect("nz")];
    assert!(ReplyMention::new(MentionUserId::Number(1), "", at.clone(), None).is_err());
    assert!(
        ReplyMention::new(
            MentionUserId::Number(1),
            "nick",
            Vec::new(),
            NonZeroU32::new(2),
        )
        .is_err()
    );
    assert!(ReplyMention::new(MentionUserId::Number(1), " ", Vec::new(), None).is_err());
    assert!(ReplyMention::by_nickname(MentionUserId::Number(0), "nick").is_err());
    assert!(ReplyMention::by_nickname(MentionUserId::Text(" ".to_owned()), "nick").is_err());
    assert!(ReplyMention::new(MentionUserId::Number(1), "nick", at, None).is_err());
}

#[test]
fn media_metadata_json_keeps_manifest_shape() {
    let empty = MediaMetadata {
        client_request_id: Some("chatbotrs:log-42:image-v1"),
        kind: "image",
        room: "room-a",
        thread_id: None,
        images: Some(Vec::new()),
        files: None,
    };
    assert_eq!(
        serde_json::to_string(&empty).expect("encode"),
        r#"{"clientRequestId":"chatbotrs:log-42:image-v1","type":"image","room":"room-a","images":[]}"#
    );
    let multiple = MediaMetadata {
        client_request_id: None,
        kind: "image_multiple",
        room: "room-a",
        thread_id: Some("12345"),
        images: Some(vec![
            PartSpec {
                index: 0,
                sha256_hex: "aaa".to_owned(),
                byte_length: 100,
                content_type: "image/jpeg",
                file_name: None,
            },
            PartSpec {
                index: 1,
                sha256_hex: "bbb".to_owned(),
                byte_length: 200,
                content_type: "image/png",
                file_name: None,
            },
        ]),
        files: None,
    };
    assert_eq!(
        serde_json::to_string(&multiple).expect("encode"),
        r#"{"type":"image_multiple","room":"room-a","threadId":"12345","images":[{"index":0,"sha256Hex":"aaa","byteLength":100,"contentType":"image/jpeg"},{"index":1,"sha256Hex":"bbb","byteLength":200,"contentType":"image/png"}]}"#
    );
}

#[test]
fn reply_accepted_response_requires_core_fields() {
    let accepted: ReplyAcceptedResponse = decode(
        br#"{"success":true,"delivery":"async","requestId":"req-001","room":"room-a","type":"text"}"#,
    )
    .expect("decode");
    assert!(accepted.success);
    assert_eq!(accepted.delivery, "async");
    assert_eq!(accepted.request_id, "req-001");
    assert_eq!(accepted.kind, "text");

    let minimal: ReplyAcceptedResponse =
        decode(br#"{"success":true,"requestId":"req-002"}"#).expect("minimal");
    assert!(minimal.success && minimal.request_id == "req-002");

    for invalid in [
        br"{}".as_slice(),
        br#"{"success":true}"#,
        br#"{"requestId":"req-001"}"#,
        br#"{"success":null,"requestId":"req-001"}"#,
        br#"{"success":true,"requestId":null}"#,
    ] {
        assert!(
            decode::<ReplyAcceptedResponse>(invalid).is_err(),
            "{}",
            String::from_utf8_lossy(invalid)
        );
    }
}

#[test]
fn reply_status_snapshot_decodes_typed_state_and_optional_detail() {
    let unknown: ReplyStatusSnapshot = decode(
        br#"{"requestId":"req-001","state":"outcome_unknown","updatedAtEpochMs":1711612800000,"detail":"external send outcome is unknown; automatic replay disabled"}"#,
    )
    .expect("decode");
    assert_eq!(
        unknown.state,
        ReplyState::Unknown("outcome_unknown".to_owned())
    );
    assert_eq!(unknown.updated_at_epoch_ms, 1_711_612_800_000);
    assert_eq!(
        unknown.detail.as_deref(),
        Some("external send outcome is unknown; automatic replay disabled")
    );
    let completed: ReplyStatusSnapshot = decode(
        br#"{"requestId":"req-002","state":"handoff_completed","updatedAtEpochMs":1711612800000}"#,
    )
    .expect("decode");
    assert_eq!(completed.state, ReplyState::HandoffCompleted);
    assert_eq!(completed.detail, None);
    assert_known_reply_states_decode();
}

fn assert_known_reply_states_decode() {
    let queued: ReplyStatusSnapshot = decode(br#"{"state":"queued"}"#).expect("queued");
    assert_eq!(queued.state, ReplyState::Queued);
    let sending: ReplyStatusSnapshot = decode(br#"{"state":"sending"}"#).expect("sending");
    assert_eq!(sending.state, ReplyState::InFlight);
    let failed: ReplyStatusSnapshot = decode(br#"{"state":"failed"}"#).expect("failed");
    assert_eq!(failed.state, ReplyState::Failed);
}

#[test]
fn reply_payload_and_file_enforce_valid_construction() {
    let file = ReplyFile::new("note.txt", "TEXT/Plain", Bytes::from_static(b"hi")).expect("file");
    assert_eq!(file.content_type().as_str(), "text/plain");
    let _meta = ReplyMeta::new()
        .with_client_request_id("req-12345678")
        .with_thread_id("42");
    let png = MediaContentType::try_from("image/png").expect("mime");
    let payload = ReplyPayload::image(Bytes::from_static(b"data"), Some(png));
    assert_eq!(payload.kind_str(), "image");
    assert_eq!(ReplyPayload::file(&file).kind_str(), "file");
}

#[test]
fn room_listing_decodes_optional_fields() {
    let rooms: RoomListResponse = decode(
        br#"{"rooms":[{"chatId":100,"type":"open","linkId":200,"activeMembersCount":50,"linkName":"test-room","linkUrl":"https://open.kakao.com/o/test","memberLimit":300,"searchable":1,"botRole":2},{"chatId":101}]}"#,
    )
    .expect("decode");
    assert_eq!(rooms.rooms.len(), 2);
    assert_eq!(
        rooms.rooms[0].link_url.as_deref(),
        Some("https://open.kakao.com/o/test")
    );
    assert_eq!(rooms.rooms[0].bot_role, Some(2));
    assert_eq!(rooms.rooms[1].chat_id, 101);
    assert_eq!(rooms.rooms[1].kind, None);
}

#[test]
fn member_listing_decodes_optional_fields() {
    let members: MemberListResponse = decode(
        br#"{"chatId":100,"linkId":200,"members":[{"userId":1001,"nickname":"alice","role":"owner","roleCode":1,"profileImageUrl":"https://img.test/a.jpg","messageCount":500,"lastActiveAt":1711612800000},{"userId":1002,"role":"member","roleCode":4,"messageCount":0}],"totalCount":2}"#,
    )
    .expect("decode");
    assert_eq!(members.total_count, 2);
    assert_eq!(
        members.members[0].profile_image_url.as_deref(),
        Some("https://img.test/a.jpg")
    );
    assert_eq!(members.members[1].nickname, None);
    assert_eq!(members.members[1].last_active_at, None);
}

#[test]
fn stats_response_decodes_message_type_counts() {
    let stats: StatsResponse = decode(
        br#"{"chatId":100,"period":{"from":1711526400000,"to":1711612800000},"totalMessages":1234,"activeMembers":42,"topMembers":[{"userId":1001,"nickname":"alice","messageCount":200,"lastActiveAt":1711612800000,"messageTypes":{"text":150,"image":50}}]}"#,
    )
    .expect("decode");
    assert_eq!(stats.period.from, 1_711_526_400_000);
    assert_eq!(stats.total_messages, 1234);
    assert_eq!(
        stats.top_members[0].message_types,
        BTreeMap::from([("image".to_owned(), 50), ("text".to_owned(), 150)])
    );
}

#[test]
fn nickname_event_keeps_exact_64_bit_identifiers() {
    let event = MemberNicknameUpdatedEvent::decode(
        r#"{"type":"member_nickname_updated","sourceLogId":1000000000001,"rawSourceLogId":1,"sourceGenerationId":1,"sourceAccountId":"123456789","chatLogId":"165595","chatId":18479861808840308,"userId":8691114094424718810,"previousDisplayName":"카푸치노","currentDisplayName":"카푸카푸","createdAtMs":1778226335000}"#.as_bytes(),
    )
    .expect("decode");
    assert_eq!(event.kind, "member_nickname_updated");
    assert_eq!(event.chat_log_id.as_deref(), Some("165595"));
    assert_eq!(event.chat_id, 18_479_861_808_840_308);
    assert_eq!(event.user_id, 8_691_114_094_424_718_810);
    assert_eq!(event.previous_display_name, "카푸치노");
    assert_eq!(event.created_at_ms, 1_778_226_335_000);
}

#[test]
fn nickname_history_search_response_decodes() {
    let response: NicknameHistorySearchResponse = decode(
        br#"{"complete":true,"truncated":true,"asOfSourceLogId":165595,"durableHeadSourceLogId":165595,"matches":[{"userId":7,"latestNickname":"b","history":[{"previousDisplayName":"a","currentDisplayName":"b","sourceLogId":3,"createdAtMs":4}]}]}"#,
    )
    .expect("decode");
    assert!(response.complete && response.truncated);
    assert_eq!(response.matches[0].history[0].current_display_name, "b");
}

#[test]
fn recent_messages_request_omits_empty_filters() {
    let request = QueryRecentMessagesRequest::new(1).with_limit(NonZeroU32::new(50).expect("nz"));
    assert_eq!(
        serde_json::to_string(&request).expect("encode"),
        r#"{"chatId":1,"limit":50}"#
    );
}

#[test]
fn media_chunk_response_requires_every_member_exactly() {
    let sha = "a".repeat(64);
    let valid = format!(
        r#"{{"chunkBase64":"AA==","totalLength":1,"mimeType":"image/png","sha256":"{sha}","eof":true,"mediaCount":1}}"#
    );
    assert!(decode::<MediaChunkResponse>(valid.as_bytes()).is_ok());
    let drifted = [
        valid.replace(
            r#""mediaCount":1"#,
            r#""mediaCount":1,"path":"/private/cache""#,
        ),
        valid.replace(r#","mediaCount":1"#, ""),
        valid.replace(r#""mediaCount":1"#, r#""mediaCount":1,"mediaCount":1"#),
        format!("{valid}{{}}"),
        valid.replace(r#""eof":true"#, r#""eof":null"#),
        valid.replace("mediaCount", "MediaCount"),
    ];
    for body in drifted {
        assert!(
            decode::<MediaChunkResponse>(body.as_bytes()).is_err(),
            "{body}"
        );
    }
}
