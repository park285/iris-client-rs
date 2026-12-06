#[cfg(test)]
mod tests;

use serde::Deserialize;

use super::message::{EventPayload, Message};
use crate::json::{self, nullable};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageContext {
    route: String,
    room_id: String,
    message_type: String,
    event_payload: Option<EventPayload>,
    event_type: String,
    event_kind: String,
    event_status: String,
    event_schema_version: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SemanticHeader {
    #[serde(rename = "type", deserialize_with = "nullable")]
    event_type: String,
    #[serde(deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    status: String,
    #[serde(rename = "schemaVersion")]
    schema_version: Option<i64>,
}

fn semantic_header(payload: &EventPayload) -> SemanticHeader {
    let raw = payload.get().trim();
    if raw.is_empty() {
        return SemanticHeader::default();
    }
    json::decode(raw.as_bytes()).unwrap_or_default()
}

impl MessageContext {
    pub fn new(message: &Message) -> Self {
        let header = message
            .json
            .event_payload
            .as_ref()
            .map_or_default(semantic_header);
        Self {
            route: message.json.route.trim().to_owned(),
            room_id: message.room.trim().to_owned(),
            message_type: message.json.message_type.trim().to_owned(),
            event_payload: message.json.event_payload.clone(),
            event_type: header.event_type.trim().to_owned(),
            event_kind: header.kind.trim().to_owned(),
            event_status: header.status.trim().to_owned(),
            event_schema_version: header.schema_version,
        }
    }

    pub fn route(&self) -> &str {
        &self.route
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    pub const fn event_payload(&self) -> Option<&EventPayload> {
        self.event_payload.as_ref()
    }

    pub fn event_type(&self) -> &str {
        if self.event_type.is_empty() {
            &self.message_type
        } else {
            &self.event_type
        }
    }

    pub fn event_kind(&self) -> &str {
        &self.event_kind
    }

    pub fn event_status(&self) -> &str {
        &self.event_status
    }

    pub const fn event_schema_version(&self) -> Option<i64> {
        self.event_schema_version
    }
}
