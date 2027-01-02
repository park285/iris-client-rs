mod content_type;
mod context;
mod handler;
mod lifecycle;
mod message;
#[cfg(test)]
mod tests;
mod verify;

pub use self::context::MessageContext;
pub use self::handler::{
    Admission, BoxError, DEFAULT_MAX_BODY_BYTES, Handler, HandlerBuilder, MessageAdmitter, Metrics,
    SetOnceNonceStore, SignatureVersionDiagnostics,
};
pub use self::message::{
    EventPayload, Message, MessageJson, WebhookMention, WebhookRequest, decode_message,
};

pub const PATH_WEBHOOK: &str = "/webhook/iris";

pub const MESSAGE_TYPE_TEXT: &str = "1";
pub const MESSAGE_TYPE_PHOTO: &str = "2";
pub const MESSAGE_TYPE_FILE: &str = "18";
pub const MESSAGE_TYPE_REPLY: &str = "26";
pub const MESSAGE_TYPE_MULTI_PHOTO: &str = "27";

pub const ROOM_TYPE_DIRECT_CHAT: &str = "DirectChat";
pub const ROOM_TYPE_MULTI_CHAT: &str = "MultiChat";
pub const OPEN_CHAT_ROOM_TYPE_PREFIX: &str = "O";

pub fn is_open_chat(room_type: &str, room_link_id: &str) -> bool {
    !room_link_id.trim().is_empty()
        || room_type
            .trim()
            .get(..OPEN_CHAT_ROOM_TYPE_PREFIX.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(OPEN_CHAT_ROOM_TYPE_PREFIX))
}

pub const MAX_REFERENCED_IMAGES: usize = 10;
pub const MAX_REFERENCED_IMAGE_URL_BYTES: usize = 2048;

pub const EVENT_TYPE_KAKAO_FEED: &str = "kakao_feed";
pub const KAKAO_FEED_SCHEMA_VERSION: i64 = 1;

pub const KAKAO_FEED_STATUS_RECOGNIZED: &str = "recognized";
pub const KAKAO_FEED_STATUS_UNKNOWN: &str = "unknown";
pub const KAKAO_FEED_STATUS_SCHEMA_ERROR: &str = "schema_error";
pub const KAKAO_FEED_STATUS_DECODE_ERROR: &str = "decode_error";

pub const KAKAO_FEED_KIND_USER_JOINED: &str = "user_joined";
pub const KAKAO_FEED_KIND_USER_LEFT: &str = "user_left";
pub const KAKAO_FEED_KIND_OPEN_LINK_USER_JOINED: &str = "open_link_user_joined";
pub const KAKAO_FEED_KIND_OPEN_LINK_DELETED: &str = "open_link_deleted";
pub const KAKAO_FEED_KIND_USER_KICKED: &str = "user_kicked";
pub const KAKAO_FEED_KIND_MODERATOR_ADDED: &str = "moderator_added";
pub const KAKAO_FEED_KIND_MODERATOR_REMOVED: &str = "moderator_removed";
pub const KAKAO_FEED_KIND_MESSAGE_DELETED: &str = "message_deleted";
pub const KAKAO_FEED_KIND_HOST_CHANGED: &str = "host_changed";
pub const KAKAO_FEED_KIND_MESSAGE_CHANGED: &str = "message_changed";
pub const KAKAO_FEED_KIND_MESSAGE_HIDDEN: &str = "message_hidden";
pub const KAKAO_FEED_KIND_MANAGER_SPEAKER_MODE: &str = "manager_speaker_mode";
pub const KAKAO_FEED_KIND_UNKNOWN: &str = "unknown";
