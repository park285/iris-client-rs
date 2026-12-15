use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    EventPayload, ParseFailure, WebhookMention, WebhookRequest, build_message_json, decode_message,
    parse_request,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadVector {
    name: String,
    payload_json: String,
}

fn payload_vectors() -> Vec<PayloadVector> {
    let vectors: Vec<PayloadVector> = serde_json::from_str(include_str!(
        "../../../testdata/webhook_payload_vectors.json"
    ))
    .expect("payload vectors parse");
    assert!(!vectors.is_empty());
    vectors
}

fn request(message_id: &str, text: &str) -> WebhookRequest {
    WebhookRequest {
        message_id: message_id.to_owned(),
        text: text.to_owned(),
        room: "room-a".to_owned(),
        sender: "alice".to_owned(),
        user_id: "user-1".to_owned(),
        ..WebhookRequest::default()
    }
}

fn assert_round_trip(value: &WebhookRequest, expected: &Value) {
    let encoded = serde_json::to_string(value).expect("encode");
    let actual: Value = serde_json::from_str(&encoded).expect("encoded json");
    assert_eq!(&actual, expected);
    let decoded: WebhookRequest = crate::json::decode(encoded.as_bytes()).expect("decode");
    assert_eq!(&decoded, value);
}

#[test]
fn request_json_omits_unset_optional_fields() {
    assert_round_trip(
        &request("msg-1", "hello"),
        &json!({
            "messageId": "msg-1",
            "text": "hello",
            "room": "room-a",
            "sender": "alice",
            "userId": "user-1",
        }),
    );
}

#[test]
fn request_json_round_trips_optional_fields() {
    let value = WebhookRequest {
        route: "default".to_owned(),
        source_log_id: 1_000_000_000_001,
        source_created_at_ms: 1_700_000_000_000,
        raw_source_log_id: Some(1),
        source_generation_id: Some(1),
        source_account_id: "123456789".to_owned(),
        chat_log_id: "chat-1".to_owned(),
        room_type: "OD".to_owned(),
        room_link_id: "link-1".to_owned(),
        thread_id: "12345".to_owned(),
        thread_scope: Some(3),
        message_type: "1".to_owned(),
        is_mine: Some(true),
        origin: "WRITE".to_owned(),
        attachment: r#"{"url":"test"}"#.to_owned(),
        ..request("msg-1", "hello")
    };
    assert_round_trip(
        &value,
        &json!({
            "route": "default",
            "messageId": "msg-1",
            "sourceLogId": 1_000_000_000_001_i64,
            "sourceCreatedAtMs": 1_700_000_000_000_i64,
            "rawSourceLogId": 1,
            "sourceGenerationId": 1,
            "sourceAccountId": "123456789",
            "text": "hello",
            "room": "room-a",
            "sender": "alice",
            "userId": "user-1",
            "chatLogId": "chat-1",
            "roomType": "OD",
            "roomLinkId": "link-1",
            "threadId": "12345",
            "threadScope": 3,
            "type": "1",
            "isMine": true,
            "origin": "WRITE",
            "attachment": r#"{"url":"test"}"#,
        }),
    );
}

#[test]
fn event_payload_serialization_preserves_lexemes_and_internal_whitespace() {
    let text = "한".repeat(43_690);
    let input = format!(r#"{{"value" : 1.250e+2, "escape": "\u0061", "text":"{text}"}}"#);
    let payload = EventPayload::from_json(&input).expect("payload");
    assert_eq!(serde_json::to_string(&payload).expect("serialize"), input);
}

#[test]
fn request_json_embeds_event_payload() {
    let with_payload = WebhookRequest {
        message_type: "member_nickname_updated".to_owned(),
        event_payload: Some(
            EventPayload::from_json(
                r#"{"previousDisplayName":"alice","currentDisplayName":"alice2"}"#,
            )
            .expect("payload"),
        ),
        sender: "iris-system".to_owned(),
        user_id: "0".to_owned(),
        ..request("msg-1", r#"{"type":"member_nickname_updated"}"#)
    };
    assert_round_trip(
        &with_payload,
        &json!({
            "messageId": "msg-1",
            "text": r#"{"type":"member_nickname_updated"}"#,
            "room": "room-a",
            "sender": "iris-system",
            "userId": "0",
            "type": "member_nickname_updated",
            "eventPayload": {
                "previousDisplayName": "alice",
                "currentDisplayName": "alice2",
            },
        }),
    );
}

#[test]
fn request_json_embeds_mentions() {
    let with_mentions = WebhookRequest {
        mentions: vec![
            WebhookMention {
                user_id: "8691114094424718810".to_owned(),
                at: vec![4],
                len: 4,
                ..WebhookMention::default()
            },
            WebhookMention {
                user_id: "mention-text-id".to_owned(),
                at: vec![10],
                len: 2,
                ..WebhookMention::default()
            },
        ],
        ..request("msg-1", "!누구 @카푸치노 @라떼")
    };
    assert_round_trip(
        &with_mentions,
        &json!({
            "messageId": "msg-1",
            "text": "!누구 @카푸치노 @라떼",
            "room": "room-a",
            "sender": "alice",
            "userId": "user-1",
            "mentions": [
                {"userId": "8691114094424718810", "at": [4], "len": 4},
                {"userId": "mention-text-id", "at": [10], "len": 2},
            ],
        }),
    );
}

#[test]
fn request_json_accepts_legacy_and_unknown_members() {
    let decoded: WebhookRequest = crate::json::decode(
        br#"{"text":"hello","room":"room-a","sender":"alice","userId":"user-1","senderRole":3}"#,
    )
    .expect("decode");
    assert_eq!(decoded, request("", "hello"));
    assert!(
        !serde_json::to_string(&decoded)
            .expect("encode")
            .contains("senderRole")
    );
}

fn key_set(object: &Map<String, Value>) -> BTreeSet<String> {
    object.keys().cloned().collect()
}

fn mention_keys(value: &Value) -> Vec<BTreeSet<String>> {
    value
        .get("mentions")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |mentions| {
            mentions
                .iter()
                .filter_map(Value::as_object)
                .map(key_set)
                .collect()
        })
}

#[test]
fn payload_vectors_round_trip_every_member() {
    for vector in payload_vectors() {
        let decoded: WebhookRequest =
            crate::json::decode(vector.payload_json.as_bytes()).expect("vector decodes");
        let original: Value = serde_json::from_str(&vector.payload_json).expect("vector json");
        let encoded = serde_json::to_value(&decoded).expect("encode");
        let (Some(left), Some(right)) = (original.as_object(), encoded.as_object()) else {
            panic!("{} is not an object", vector.name);
        };
        assert_eq!(key_set(left), key_set(right), "{}", vector.name);
        assert_eq!(
            mention_keys(&original),
            mention_keys(&encoded),
            "{}",
            vector.name
        );
    }
}

#[test]
fn decode_message_rejects_bodies_outside_iris_contract() {
    for body in [
        r#"{"messageId":"m-1","text":"hi","room":"r","userId":"u","mentions":[{"user_id":"1"}]}"#,
        r#"{"messageId":"m-1","text":"hi","room":"r","userId":"u","mentions":[{"userId":1}]}"#,
        r#"{"messageId":"m-1","text":"hi","userId":"u"}"#,
        r#"{"text":"hi","room":"r","userId":"u"}"#,
        "{",
        r#"{"messageId":"m-1","messageId":"m-2","text":"hi","room":"r","userId":"u"}"#,
    ] {
        assert!(decode_message(body.as_bytes()).is_err(), "{body}");
    }
    assert!(matches!(
        parse_request(br#"{"messageId":"m-1","text":"hi","userId":"u"}"#),
        Err(ParseFailure::Invalid)
    ));
    assert!(matches!(
        parse_request(br#"{"text":"hi","room":"r","userId":"u"}"#),
        Err(ParseFailure::InvalidMessageId)
    ));
}

#[test]
fn validation_counts_characters_before_trimming() {
    let spaces = " ".repeat(1024);
    let base = request("m", "hi");
    let rejected = [
        WebhookRequest {
            route: spaces.clone(),
            ..base.clone()
        },
        WebhookRequest {
            room: spaces,
            ..base.clone()
        },
        WebhookRequest {
            text: " ".repeat(16_001),
            message_type: "1".to_owned(),
            ..base.clone()
        },
        WebhookRequest {
            attachment: "x".repeat(65_537),
            ..base
        },
    ];
    for value in rejected {
        assert!(!value.is_valid());
    }
}

#[test]
fn validation_accepts_padded_values_and_multibyte_attachments() {
    let base = request("m", "hi");
    let accepted = [
        WebhookRequest {
            text: " hello ".to_owned(),
            room: " room-1 ".to_owned(),
            user_id: " user-1 ".to_owned(),
            route: " default ".to_owned(),
            ..base.clone()
        },
        WebhookRequest {
            attachment: "가".repeat(65_536),
            ..base.clone()
        },
        WebhookRequest {
            text: String::new(),
            message_type: "0".to_owned(),
            ..base.clone()
        },
    ];
    for value in accepted {
        assert!(value.is_valid());
    }
    assert!(
        !WebhookRequest {
            text: String::new(),
            ..base
        }
        .is_valid()
    );
}

#[test]
fn message_json_trims_identity_fields_without_thread_fallback() {
    let value = WebhookRequest {
        chat_log_id: "54321".to_owned(),
        room_type: "OD".to_owned(),
        room_link_id: "room-link".to_owned(),
        message_type: "2".to_owned(),
        mentions: vec![WebhookMention {
            user_id: " 8691114094424718810 ".to_owned(),
            nickname: " 카푸치노 ".to_owned(),
            at: vec![4],
            len: 4,
        }],
        event_payload: Some(EventPayload::from_json(r#"{"a":1}"#).expect("payload")),
        ..request("m", "!누구 @카푸치노")
    };
    let json = build_message_json(value);
    assert_eq!(json.thread_id, None);
    assert_eq!(json.source_log_id, None);
    assert_eq!(json.mentions[0].user_id, "8691114094424718810");
    assert_eq!(json.mentions[0].nickname, "카푸치노");
    assert_eq!(
        json.event_payload.as_ref().map(EventPayload::get),
        Some(r#"{"a":1}"#)
    );
}

#[test]
fn message_json_trims_unicode_space_and_keeps_inner_text() {
    let value = WebhookRequest {
        route: "\u{3000} default \t".to_owned(),
        origin: " WRITE ".to_owned(),
        thread_id: " \n ".to_owned(),
        ..request("m", "hi")
    };
    let json = build_message_json(value);
    assert_eq!(
        (json.route.as_str(), json.origin.as_str(), json.thread_id),
        ("default", "WRITE", None)
    );
}

#[test]
fn event_payload_rejects_json_the_webhook_decoder_rejects() {
    for raw in [r#"{"a":1,"a":2}"#, r#"{"a":"\ud800"}"#, "[1,]"] {
        assert!(EventPayload::from_json(raw).is_err(), "{raw}");
    }
    let accepted = EventPayload::from_json(r#" {"a":[1,{"b":null}]} "#);
    assert_eq!(
        accepted.as_ref().map(EventPayload::get).ok(),
        Some(r#"{"a":[1,{"b":null}]}"#)
    );
}

#[test]
fn null_event_payload_is_kept_as_raw_null() {
    let decoded: WebhookRequest = crate::json::decode(
        br#"{"messageId":"m","text":"hi","room":"r","userId":"u","eventPayload":null}"#,
    )
    .expect("decode");
    assert_eq!(
        decoded.event_payload.as_ref().map(EventPayload::get),
        Some("null")
    );
}
