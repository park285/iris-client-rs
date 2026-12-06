mod client;
mod dial_guard;
mod endpoint;
mod error;
mod hmac;
mod json;
mod media;
mod multipart;
mod redact;
mod reply;
mod transport;
mod types;
pub mod webhook;
pub mod webhooksign;

pub use client::{
    Client, ClientBuilder, PATH_HEALTH, PATH_QUERY_MEMBER_STATS, PATH_QUERY_RECENT_MESSAGES,
    PATH_READY, PATH_REPLY, PATH_REPLY_STATUS, PATH_ROOMS, ReplyFile, RoomEventsQuery, SendOptions,
    TransportKind, validate_client_request_id,
};
pub use dial_guard::{BaseUrlDialGuard, DialGuardOptions};
pub use endpoint::{BaseEndpoint, parse_base_endpoint};
pub use error::{
    Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, TransportError,
};
pub use hmac::{
    EMPTY_BODY_SHA256_HEX, HEADER_IRIS_BODY_SHA256, HEADER_IRIS_MESSAGE_ID, HEADER_IRIS_NONCE,
    HEADER_IRIS_SIGNATURE, HEADER_IRIS_SIGNATURE_VERSION, HEADER_IRIS_TIMESTAMP,
    SIGNATURE_VERSION_V3,
};
pub use reply::{
    REPLY_ADMISSION_RETENTION, REPLY_AUTOMATIC_REPLAY_HORIZON,
    REPLY_FAILURE_REASON_ROOM_NOT_JOINED, REPLY_REISSUE_MAX_GENERATIONS,
    REPLY_REPLAY_HORIZON_MARGIN, ReissueError, ReissueFailure, ReplyStatusClass,
    classify_reply_status, reissued_client_request_id, reply_status_room_not_joined,
    send_with_reissue,
};
pub use transport::{DialGuard, GuardError, GuardFuture};
pub use types::{
    EVENT_TYPE_MEMBER_NICKNAME_UPDATED, MediaChunkRequest, MediaChunkResponse, MemberInfo,
    MemberListResponse, MemberNicknameUpdatedEvent, MemberStats, MentionUserId,
    NicknameHistoryEntry, NicknameHistorySearchMatch, NicknameHistorySearchResponse, PeriodRange,
    QueryMemberStatsRequest, QueryRecentMessagesRequest, RecentMessage, RecentMessagesResponse,
    ReplyAcceptedResponse, ReplyMention, ReplyStatusSnapshot, RoomEventRecord, RoomListResponse,
    RoomSummary, StatsResponse,
};
