use super::MessageContext;
use crate::webhook::{EventPayload, Message, MessageJson};

fn payload(json: &str) -> EventPayload {
    EventPayload::from_json(json.to_owned()).expect("payload")
}

#[test]
fn context_normalizes_envelope_and_reads_semantic_header() {
    let message = Message {
        msg: "exact text".to_owned(),
        room: " 42 ".to_owned(),
        sender: None,
        json: MessageJson {
            user_id: " 7 ".to_owned(),
            route: " events ".to_owned(),
            message_type: " 0 ".to_owned(),
            message_id: " msg ".to_owned(),
            event_payload: Some(payload(
                r#"{"type":"kakao_feed","schemaVersion":1,"status":"recognized","kind":"user_joined"}"#,
            )),
            ..MessageJson::default()
        },
    };
    let context = MessageContext::new(&message);
    assert_eq!(context.room_id(), "42");
    assert_eq!(context.route(), "events");
    assert_eq!(context.event_type(), "kakao_feed");
    assert_eq!(context.event_kind(), "user_joined");
    assert_eq!(context.event_status(), "recognized");
    assert_eq!(context.event_schema_version(), Some(1));
}

#[test]
fn context_falls_back_to_message_type_and_snapshots_values() {
    let mut message = Message {
        msg: " raw ".to_owned(),
        room: " room ".to_owned(),
        sender: None,
        json: MessageJson {
            message_type: " 1 ".to_owned(),
            event_payload: Some(payload(r#"{"type":42}"#)),
            ..MessageJson::default()
        },
    };
    let context = MessageContext::new(&message);
    message.room = "changed".to_owned();
    assert_eq!(context.room_id(), "room");
    assert_eq!(context.event_type(), "1");
    assert_eq!(context.event_schema_version(), None);
    assert_eq!(
        context.event_payload().map(EventPayload::get),
        Some(r#"{"type":42}"#)
    );
}

#[test]
fn duplicate_header_names_disable_the_semantic_header() {
    let message = Message {
        json: MessageJson {
            message_type: "1".to_owned(),
            event_payload: Some(
                serde_json::from_str(r#"{"type":"a","type":"b","schemaVersion":1}"#)
                    .expect("payload"),
            ),
            ..MessageJson::default()
        },
        ..Message::default()
    };
    let context = MessageContext::new(&message);
    assert_eq!(context.event_type(), "1");
    assert_eq!(context.event_schema_version(), None);
}
