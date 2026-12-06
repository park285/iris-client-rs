#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize, Serializer};

use crate::json::{is_zero, nullable};

#[expect(
    clippy::ref_option,
    reason = "serde skip_serializing_if passes the field by reference"
)]
fn is_empty_text(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(str::is_empty)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionUserId {
    Text(String),
    Number(i64),
}

impl Default for MentionUserId {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl MentionUserId {
    pub(crate) fn normalized(&self) -> Result<Self, String> {
        match self {
            Self::Text(text) if text.trim().is_empty() => {
                Err("iris: mention userId must not be blank".to_owned())
            }
            Self::Text(text) => Ok(Self::Text(text.trim().to_owned())),
            Self::Number(number) if *number <= 0 => Err(format!(
                "iris: mention userId must be positive, got {number}"
            )),
            Self::Number(number) => Ok(Self::Number(*number)),
        }
    }
}

impl Serialize for MentionUserId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => serializer.serialize_str(text),
            Self::Number(number) => serializer.serialize_i64(*number),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyMention {
    pub user_id: MentionUserId,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub nickname: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<i64>,
    #[serde(skip_serializing_if = "is_zero")]
    pub len: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<&'a str>,
    #[serde(rename = "type")]
    pub kind: &'a str,
    pub room: &'a str,
    pub data: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<ReplyMention>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PartSpec<'a> {
    pub index: usize,
    pub sha256_hex: String,
    pub byte_length: usize,
    pub content_type: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<&'a str>,
    #[serde(rename = "type")]
    pub kind: &'a str,
    pub room: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<PartSpec<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<PartSpec<'a>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplyAcceptedResponse {
    #[serde(deserialize_with = "nullable")]
    pub success: bool,
    #[serde(deserialize_with = "nullable")]
    pub delivery: String,
    #[serde(deserialize_with = "nullable")]
    pub request_id: String,
    #[serde(deserialize_with = "nullable")]
    pub room: String,
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplyStatusSnapshot {
    #[serde(deserialize_with = "nullable")]
    pub request_id: String,
    #[serde(deserialize_with = "nullable")]
    pub state: String,
    #[serde(deserialize_with = "nullable")]
    pub updated_at_epoch_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomListResponse {
    #[serde(deserialize_with = "nullable")]
    pub rooms: Vec<RoomSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomSummary {
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_members_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_name: Option<String>,
    #[serde(rename = "linkUrl", skip_serializing_if = "Option::is_none")]
    pub link_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub searchable: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_role: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemberListResponse {
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_id: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub members: Vec<MemberInfo>,
    #[serde(deserialize_with = "nullable")]
    pub total_count: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemberInfo {
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub role: String,
    #[serde(deserialize_with = "nullable")]
    pub role_code: i64,
    #[serde(rename = "profileImageUrl", skip_serializing_if = "Option::is_none")]
    pub profile_image_url: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub message_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StatsResponse {
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub period: PeriodRange,
    #[serde(deserialize_with = "nullable")]
    pub total_messages: i64,
    #[serde(deserialize_with = "nullable")]
    pub active_members: i64,
    #[serde(deserialize_with = "nullable")]
    pub top_members: Vec<MemberStats>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PeriodRange {
    #[serde(deserialize_with = "nullable")]
    pub from: i64,
    #[serde(deserialize_with = "nullable")]
    pub to: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemberStats {
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub message_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<i64>,
    #[serde(deserialize_with = "nullable")]
    pub message_types: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryMemberStatsRequest {
    pub chat_id: i64,
    #[serde(skip_serializing_if = "is_empty_text")]
    pub period: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_messages: Option<NonZeroU32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRecentMessagesRequest {
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_created_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until_created_at: Option<i64>,
    #[serde(skip_serializing_if = "is_empty_text")]
    pub thread_id: Option<String>,
    #[serde(rename = "chatLogIds", skip_serializing_if = "Vec::is_empty")]
    pub chat_log_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecentMessagesResponse {
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub messages: Vec<RecentMessage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecentMessage {
    #[serde(deserialize_with = "nullable")]
    pub sequence_id: i64,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub chat_log_id: String,
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub message: String,
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: i64,
    #[serde(deserialize_with = "nullable")]
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomEventRecord {
    #[serde(deserialize_with = "nullable")]
    pub id: i64,
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub event_type: String,
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub payload: String,
    #[serde(deserialize_with = "nullable")]
    pub created_at_ms: i64,
}

pub const EVENT_TYPE_MEMBER_NICKNAME_UPDATED: &str = "member_nickname_updated";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemberNicknameUpdatedEvent {
    #[serde(rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    #[serde(deserialize_with = "nullable")]
    pub source_log_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_source_log_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_generation_id: Option<i64>,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub source_account_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_log_id: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub previous_display_name: String,
    #[serde(deserialize_with = "nullable")]
    pub current_display_name: String,
    #[serde(deserialize_with = "nullable")]
    pub created_at_ms: i64,
}

impl MemberNicknameUpdatedEvent {
    pub fn decode(payload: &[u8]) -> Result<Self, serde_json::Error> {
        crate::json::decode(payload)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NicknameHistorySearchResponse {
    #[serde(deserialize_with = "nullable")]
    pub complete: bool,
    #[serde(deserialize_with = "nullable")]
    pub truncated: bool,
    #[serde(deserialize_with = "nullable")]
    pub as_of_source_log_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub durable_head_source_log_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub matches: Vec<NicknameHistorySearchMatch>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NicknameHistorySearchMatch {
    #[serde(deserialize_with = "nullable")]
    pub user_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub latest_nickname: String,
    #[serde(deserialize_with = "nullable")]
    pub history: Vec<NicknameHistoryEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NicknameHistoryEntry {
    #[serde(deserialize_with = "nullable")]
    pub previous_display_name: String,
    #[serde(deserialize_with = "nullable")]
    pub current_display_name: String,
    #[serde(deserialize_with = "nullable")]
    pub source_log_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub created_at_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaChunkRequest {
    pub message_id: String,
    pub source_generation_id: i64,
    pub raw_source_log_id: i64,
    pub source_log_id: i64,
    pub chat_id: String,
    pub chat_log_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub media_index: i64,
    pub offset: i64,
    pub length: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MediaChunkResponse {
    pub chunk_base64: String,
    pub total_length: i64,
    pub mime_type: String,
    pub sha256: String,
    pub eof: bool,
    pub media_count: i64,
}
