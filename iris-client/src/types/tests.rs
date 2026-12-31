use std::collections::BTreeMap;
use std::num::NonZeroU32;

use bytes::Bytes;
use serde_json::json;

use super::reply::MAX_SINGLE_FILE_BYTES;
use super::{
    MediaMetadata, MemberListResponse, MemberNicknameUpdatedEvent, MentionUserId,
    NicknameHistorySearchResponse, PartSpec, QueryRecentMessagesRequest, ReplyAcceptedResponse,
    ReplyFile, ReplyMention, ReplyMeta, ReplyPayload, ReplyRequest, ReplyState,
    ReplyStatusSnapshot, RoomListResponse, StatsResponse,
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
        let mut body = Vec::new();
        request.write_json(&mut body).expect("encode");
        let value: serde_json::Value = serde_json::from_slice(&body).expect("valid JSON");
        assert_eq!(value, expected);
    }
}

#[test]
fn rich_text_escapes_room_and_data_without_changing_signed_field_order() {
    let request = ReplyRequest {
        kind: "richtext",
        room: "방\"\\",
        data: "\0\n\t\",\"type\":\"text",
        ..text_request(Some("fixture-id"), Some("42"))
    };
    let mut body = Vec::new();
    request.write_json(&mut body).expect("encode");
    assert_eq!(
        body,
        r#"{"clientRequestId":"fixture-id","type":"richtext","room":"방\"\\","data":"\u0000\n\t\",\"type\":\"text","threadId":"42"}"#.as_bytes()
    );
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
    let mut body = Vec::new();
    request.write_json(&mut body).expect("encode");
    assert_eq!(
        body,
        r#"{"type":"text","room":"room-a","data":"@홍길동 hello","mentions":[{"userId":123456789,"nickname":"홍길동"},{"userId":987654321,"at":[1],"len":3},{"userId":"talk-text-id","nickname":"홍길동"}]}"#.as_bytes()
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
        images: Some(&[]),
        files: None,
    };
    assert_eq!(
        serde_json::to_string(&empty).expect("encode"),
        r#"{"clientRequestId":"chatbotrs:log-42:image-v1","type":"image","room":"room-a","images":[]}"#
    );
    let images = [
        PartSpec {
            index: 0,
            data: &Bytes::from_static(b"a"),
            content_type: "image/jpeg",
            file_name: None,
        },
        PartSpec {
            index: 1,
            data: &Bytes::from_static(b"bc"),
            content_type: "image/png",
            file_name: None,
        },
    ];
    let multiple = MediaMetadata {
        client_request_id: None,
        kind: "image_multiple",
        room: "room-a",
        thread_id: Some("12345"),
        images: Some(&images),
        files: None,
    };
    assert_eq!(
        serde_json::to_string(&multiple).expect("encode"),
        concat!(
            r#"{"type":"image_multiple","room":"room-a","threadId":"12345","images":["#,
            r#"{"index":0,"sha256Hex":"ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb","byteLength":1,"contentType":"image/jpeg"},"#,
            r#"{"index":1,"sha256Hex":"1e0bbd6c686ba050b8eb03ffeedc64fdc9d80947fce821abbe5d6dc8d252c5ac","byteLength":2,"contentType":"image/png"}]}"#,
        )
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
    assert_eq!(unknown.state, ReplyState::OutcomeUnknown);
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
    for (name, expected) in [
        ("queued", ReplyState::Queued),
        ("preparing", ReplyState::Preparing),
        ("prepared", ReplyState::Prepared),
        ("sending", ReplyState::Sending),
        ("outcome_unknown", ReplyState::OutcomeUnknown),
        (
            "future_state",
            ReplyState::Unknown("future_state".to_owned()),
        ),
        ("failed", ReplyState::Failed),
    ] {
        let body = format!(r#"{{"state":"{name}"}}"#);
        let snapshot: ReplyStatusSnapshot = decode(body.as_bytes()).expect("known state");
        assert_eq!(snapshot.state, expected, "{name}");
        assert_eq!(serde_json::to_value(&snapshot.state).unwrap(), name);
    }
}

#[test]
fn reply_payload_and_file_enforce_valid_construction() {
    let file = ReplyFile::new("note.txt", "TEXT/Plain", Bytes::from_static(b"hi")).expect("file");
    assert_eq!(file.content_type().as_str(), "text/plain");
    let _meta = ReplyMeta::new()
        .with_client_request_id(crate::ClientRequestId::new("req-12345678").unwrap())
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
fn recent_messages_request_omits_unspecified_filters() {
    let request = QueryRecentMessagesRequest::new(1).with_limit(NonZeroU32::new(50).expect("nz"));
    assert_eq!(
        serde_json::to_string(&request).expect("encode"),
        r#"{"chatId":1,"limit":50}"#
    );
}

#[test]
fn client_id_and_server_receipt_have_different_boundaries() {
    use crate::{ClientRequestId, RequestId, reissued_client_request_id};

    assert!(RequestId::new("a").is_ok());
    assert!(ClientRequestId::new("a").is_err());
    assert!(RequestId::new("  receipt  ").is_err());
    let id = ClientRequestId::new("  client-1  ").unwrap();
    assert_eq!(id.as_str(), "client-1");
    for length in 157..=161 {
        let id = ClientRequestId::new("a".repeat(length));
        assert_eq!(id.is_ok(), length <= 160);
        if let Ok(id) = id {
            for generation in 1..=2 {
                assert_eq!(
                    reissued_client_request_id(id.as_str(), generation).is_ok(),
                    length <= 157
                );
            }
        }
    }
}

#[test]
fn reply_file_validates_and_normalizes_at_construction() {
    let file = ReplyFile::new(
        "분기 보고서 final.PDF",
        "Application/PDF",
        Bytes::from_static(b"payload"),
    )
    .expect("valid");
    assert_eq!(file.content_type().as_str(), "application/pdf");
    let rejected = [
        ("a.txt", "text/plain", Bytes::new()),
        (
            "a.txt",
            "text/plain",
            Bytes::from(vec![0; MAX_SINGLE_FILE_BYTES + 1]),
        ),
        ("a\u{85}.txt", "text/plain", Bytes::from_static(b"a")),
        ("../a.txt", "text/plain", Bytes::from_static(b"a")),
        ("a\".txt", "text/plain", Bytes::from_static(b"a")),
        ("a;.txt", "text/plain", Bytes::from_static(b"a")),
        (
            "a.txt",
            "text/plain; charset=utf-8",
            Bytes::from_static(b"a"),
        ),
        ("a.txt", "text", Bytes::from_static(b"a")),
    ];
    for (name, content_type, data) in rejected {
        assert!(
            ReplyFile::new(name, content_type, data).is_err(),
            "{name:?} {content_type:?}"
        );
    }
}
