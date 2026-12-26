mod media;
mod reply;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

pub use self::media::{MEDIA_MAX_COUNT, MEDIA_MAX_TOTAL_BYTES, normalize_request};
pub use self::media::{MediaChunkRequest, MediaChunkRequestBuilder, MediaChunkResponse, MediaKind};
#[cfg(test)]
pub use self::reply::MAX_SINGLE_FILE_BYTES;
pub use self::reply::{
    FileOptions, ImageOptions, MentionUserId, ReplyAcceptedResponse, ReplyFile, ReplyMention,
    ReplyMeta, ReplyPayload, ReplyState, ReplyStatusSnapshot, TextOptions,
};
pub use self::reply::{MediaMetadata, PartSpec, ReplyRequest};
use crate::error::Error;
use crate::json::nullable;

#[expect(
    clippy::ref_option,
    reason = "serde skip_serializing_if passes the field by reference"
)]
fn is_empty_text(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(str::is_empty)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct RoomListResponse {
    #[serde(deserialize_with = "nullable")]
    pub rooms: Vec<RoomSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
pub struct PeriodRange {
    #[serde(deserialize_with = "nullable")]
    pub from: i64,
    #[serde(deserialize_with = "nullable")]
    pub to: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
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
#[non_exhaustive]
pub struct QueryMemberStatsRequest {
    pub chat_id: i64,
    #[serde(skip_serializing_if = "is_empty_text")]
    pub period: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_messages: Option<NonZeroU32>,
}

impl QueryMemberStatsRequest {
    pub const fn new(chat_id: i64) -> Self {
        Self {
            chat_id,
            period: None,
            limit: None,
            min_messages: None,
        }
    }

    #[must_use]
    pub fn with_period(mut self, period: impl Into<String>) -> Self {
        self.period = Some(period.into());
        self
    }

    #[must_use]
    pub const fn with_limit(mut self, limit: NonZeroU32) -> Self {
        self.limit = Some(limit);
        self
    }

    #[must_use]
    pub const fn with_min_messages(mut self, min_messages: NonZeroU32) -> Self {
        self.min_messages = Some(min_messages);
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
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

impl QueryRecentMessagesRequest {
    pub const fn new(chat_id: i64) -> Self {
        Self {
            chat_id,
            limit: None,
            after_id: None,
            before_id: None,
            since_created_at: None,
            until_created_at: None,
            thread_id: None,
            chat_log_ids: Vec::new(),
        }
    }

    #[must_use]
    pub const fn with_limit(mut self, limit: NonZeroU32) -> Self {
        self.limit = Some(limit);
        self
    }

    #[must_use]
    pub const fn with_after_id(mut self, after_id: i64) -> Self {
        self.after_id = Some(after_id);
        self
    }

    #[must_use]
    pub const fn with_before_id(mut self, before_id: i64) -> Self {
        self.before_id = Some(before_id);
        self
    }

    #[must_use]
    pub const fn with_since_created_at(mut self, since_created_at: i64) -> Self {
        self.since_created_at = Some(since_created_at);
        self
    }

    #[must_use]
    pub const fn with_until_created_at(mut self, until_created_at: i64) -> Self {
        self.until_created_at = Some(until_created_at);
        self
    }

    #[must_use]
    pub fn with_thread_id(mut self, thread_id: impl Into<String>) -> Self {
        self.thread_id = Some(thread_id.into());
        self
    }

    #[must_use]
    pub fn with_chat_log_ids(mut self, chat_log_ids: Vec<String>) -> Self {
        self.chat_log_ids = chat_log_ids;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
pub struct RecentMessagesResponse {
    #[serde(deserialize_with = "nullable")]
    pub chat_id: i64,
    #[serde(deserialize_with = "nullable")]
    pub messages: Vec<RecentMessage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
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
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        crate::json::decode(payload)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[non_exhaustive]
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
#[non_exhaustive]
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
#[non_exhaustive]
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
