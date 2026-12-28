mod epoch;
mod exchange;
mod request;
mod retry_after;
mod send;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt::{self, NumBuffer};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use http::Method;
use tokio::time::Instant;

use self::epoch::Epoch;
use self::request::Call;
use crate::endpoint::{self, BaseEndpoint};
use crate::error::{Error, ErrorKind, TransportError, redacted_url};
use crate::hmac::Signer;
use crate::media;
use crate::request_target::build_target;
use crate::transport::{Body, DialGuard, H3Transport, Outgoing, Transport};
use crate::types::{
    MediaChunkRequest, MediaChunkResponse, MemberListResponse, NicknameHistorySearchResponse,
    QueryMemberStatsRequest, QueryRecentMessagesRequest, RecentMessagesResponse,
    ReplyStatusSnapshot, RoomEventRecord, RoomListResponse, StatsResponse,
};

pub const PATH_REPLY: &str = "/reply";
pub const PATH_REPLY_STATUS: &str = "/reply-status";
pub const PATH_READY: &str = "/ready";
pub const PATH_HEALTH: &str = "/health";
pub const PATH_ROOMS: &str = "/rooms";
pub const PATH_QUERY_MEMBER_STATS: &str = "/query/member-stats";
pub const PATH_QUERY_RECENT_MESSAGES: &str = "/query/recent-messages";
pub const PATH_AUTH_EPOCH: &str = "/auth/epoch";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
pub const LONGEST_WAIT: Duration = Duration::from_hours(30 * 365 * 24);
const PING_TIMEOUT: Duration = Duration::from_secs(5);
const PING_DRAIN_MAX_BYTES: usize = 4 << 10;
const CLIENT_REQUEST_ID_MIN: usize = 8;
const CLIENT_REQUEST_ID_MAX: usize = 160;
const PATH_SEGMENT_MAX: usize = 160;
const MIME_IMAGE_PNG: &str = "image/png";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransportKind {
    #[default]
    H3,
    Http1,
}

impl TransportKind {
    pub fn parse(value: &str) -> Result<Self, Error> {
        let name = value.trim();
        [Self::H3, Self::Http1]
            .into_iter()
            .find(|kind| name.eq_ignore_ascii_case(kind.as_str()))
            .ok_or_else(|| {
                Error::invalid_input(format!(
                    "iris: unsupported transport {value:?} (want h3 or http1)"
                ))
            })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H3 => "h3",
            Self::Http1 => "http1",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomEventsQuery {
    pub chat_id: i64,
    pub user_id: Option<i64>,
    pub event_type: Option<String>,
    pub limit: Option<NonZeroU32>,
    pub after: Option<NonZeroU64>,
    pub before: Option<NonZeroU64>,
    pub descending: bool,
}

#[non_exhaustive]
pub struct ClientBuilder {
    base_url: String,
    bot_token: String,
    transport: TransportKind,
    timeout: Duration,
    h3_server_name: Option<String>,
    h3_ca_cert_file: Option<PathBuf>,
    h3_dial_guard: Option<Arc<dyn DialGuard>>,
    unrestricted_http1: bool,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("base_url", &redacted_url(&self.base_url))
            .field("transport", &self.transport)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Default for ClientBuilder {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            bot_token: String::new(),
            transport: TransportKind::H3,
            timeout: DEFAULT_TIMEOUT,
            h3_server_name: None,
            h3_ca_cert_file: None,
            h3_dial_guard: None,
            unrestricted_http1: false,
        }
    }
}

impl ClientBuilder {
    #[must_use]
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    #[must_use]
    pub fn bot_token(mut self, bot_token: impl Into<String>) -> Self {
        self.bot_token = bot_token.into();
        self
    }

    #[must_use]
    pub const fn transport(mut self, transport: TransportKind) -> Self {
        self.transport = transport;
        self
    }

    #[must_use]
    pub const fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn h3_server_name(mut self, server_name: &str) -> Self {
        let server_name = server_name.trim();
        self.h3_server_name = (!server_name.is_empty()).then(|| server_name.to_owned());
        self
    }

    #[must_use]
    pub fn h3_ca_cert_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.h3_ca_cert_file = Some(path.into());
        self
    }

    #[must_use]
    pub fn h3_dial_guard(mut self, guard: impl DialGuard + 'static) -> Self {
        self.h3_dial_guard = Some(Arc::new(guard));
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn unrestricted_http1_for_tests(mut self) -> Self {
        self.transport = TransportKind::Http1;
        self.unrestricted_http1 = true;
        self
    }

    pub fn build(self) -> Result<Client, Error> {
        let base_url = self.base_url.trim();
        if base_url.is_empty() {
            return Err(Error::invalid_input("iris: base URL is required"));
        }
        let bot_token = self.bot_token.trim();
        if bot_token.is_empty() {
            return Err(Error::invalid_input("iris: bot token is required"));
        }
        if self.timeout.is_zero() {
            return Err(Error::invalid_input(
                "iris: client timeout must be positive",
            ));
        }
        let timeout = self.timeout.min(LONGEST_WAIT);
        let base = endpoint::parse(base_url).map_err(|message| {
            Error::invalid_input(format!("iris: invalid base endpoint: {message}"))
        })?;
        let transport = match self.transport {
            TransportKind::Http1 if !endpoint::is_loopback_host(base.hostname()) => {
                Err(Error::from_kind(ErrorKind::Http1ProbeOnly))
            }
            TransportKind::Http1 if base.scheme() != "http" => Err(Error::invalid_input(
                "iris: http1 transport requires an http base URL",
            )),
            TransportKind::Http1 => Ok(Transport::Http1),
            TransportKind::H3 if base.scheme() != "https" => Err(Error::invalid_input(format!(
                "iris: h3 transport requires https base URL, got {}",
                base.scheme()
            ))),
            TransportKind::H3 => H3Transport::new(
                &base,
                self.h3_ca_cert_file.as_deref(),
                self.h3_server_name,
                self.h3_dial_guard,
            )
            .map(|transport| Transport::H3(Box::new(transport)))
            .map_err(|error| error.context("build h3 transport")),
        }
        .map_err(|error| error.context("select transport"))?;
        Ok(Client {
            inner: Arc::new(Inner {
                signer: Signer::new(bot_token),
                http1_probe_only: self.transport == TransportKind::Http1
                    && !self.unrestricted_http1,
                base,
                transport,
                timeout,
                epoch: Epoch::default(),
                closed: AtomicBool::new(false),
                closing: tokio::sync::Mutex::new(Closing::Pending),
            }),
        })
    }
}

pub struct Inner {
    base: BaseEndpoint,
    signer: Signer,
    transport: Transport,
    timeout: Duration,
    http1_probe_only: bool,
    epoch: Epoch,
    closed: AtomicBool,
    closing: tokio::sync::Mutex<Closing>,
}

enum Closing {
    Pending,
    Running(tokio::task::JoinHandle<()>),
    Complete,
}

impl Inner {
    async fn close_transport(self: Arc<Self>) {
        if let Transport::H3(transport) = &self.transport {
            transport.close().await;
        }
    }

    fn check_open(&self) -> Result<(), Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::not_sent("", Some(Error::closed(None))));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base_url", &self.inner.base.as_str())
            .field("transport", &self.inner.transport)
            .field("timeout", &self.inner.timeout)
            .finish_non_exhaustive()
    }
}

const fn request_id_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-')
}

pub fn validate_client_request_id(id: &str) -> Result<(), Error> {
    let id = id.trim();
    let valid = (CLIENT_REQUEST_ID_MIN..=CLIENT_REQUEST_ID_MAX).contains(&id.len())
        && id.bytes().all(request_id_byte);
    if valid {
        return Ok(());
    }
    Err(Error::invalid_input(
        "iris: clientRequestId must be 8..160 ASCII bytes using [A-Za-z0-9._:-]",
    ))
}

pub fn safe_path_segment<'a>(label: &str, value: &'a str) -> Result<&'a str, Error> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input(format!(
            "iris: {label} must not be blank"
        )));
    }
    if trimmed.len() > PATH_SEGMENT_MAX {
        return Err(Error::invalid_input(format!(
            "iris: {label} must be <= {PATH_SEGMENT_MAX} ASCII bytes"
        )));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(Error::invalid_input(format!(
            "iris: {label} must not be a dot segment"
        )));
    }
    if !trimmed.bytes().all(request_id_byte) {
        return Err(Error::invalid_input(format!(
            "iris: {label} must use only [A-Za-z0-9._:-]"
        )));
    }
    Ok(trimmed)
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }

    pub fn base_url(&self) -> &str {
        self.inner.base.as_str()
    }

    pub async fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        if matches!(self.inner.transport, Transport::Http1) {
            return;
        }
        self.finish_close().await;
    }

    async fn finish_close(&self) {
        let mut closing = self.inner.closing.lock().await;
        loop {
            match &mut *closing {
                Closing::Pending => {
                    *closing =
                        Closing::Running(tokio::spawn(Arc::clone(&self.inner).close_transport()));
                }
                Closing::Running(task) => {
                    *closing = match task.await {
                        Ok(()) => Closing::Complete,
                        Err(error) if error.is_cancelled() => Closing::Pending,
                        Err(error) => std::panic::resume_unwind(error.into_panic()),
                    };
                }
                Closing::Complete => return,
            }
        }
    }
}

impl Client {
    pub async fn get_reply_status(
        &self,
        request_id: impl AsRef<str>,
    ) -> Result<ReplyStatusSnapshot, Error> {
        self.inner.check_open()?;
        let segment = safe_path_segment("request ID", request_id.as_ref())
            .map_err(|error| error.context("get reply status"))?;
        let path = [PATH_REPLY_STATUS, "/", segment].concat();
        let snapshot: ReplyStatusSnapshot = self.inner.get(&path).await?;
        if snapshot.request_id != segment {
            return Err(Error::transport(TransportError::new(
                "get reply status",
                &path,
                true,
                Some(Error::from_kind(ErrorKind::ReplyStatusIdentityMismatch)),
            )));
        }
        Ok(snapshot)
    }

    pub async fn query_member_stats(
        &self,
        request: &QueryMemberStatsRequest,
    ) -> Result<StatsResponse, Error> {
        self.inner.check_open()?;
        let capacity = 64 + request.period.as_ref().map_or(0, String::len);
        let call = Call::json(PATH_QUERY_MEMBER_STATS, request, true, capacity)?;
        self.inner
            .request_typed(&call)
            .await
            .map(|(_, value)| value)
            .map_err(|error| error.context("query member stats"))
    }

    pub async fn query_recent_messages(
        &self,
        request: &QueryRecentMessagesRequest,
    ) -> Result<RecentMessagesResponse, Error> {
        self.inner.check_open()?;
        let capacity = 128
            + request.thread_id.as_ref().map_or(0, String::len)
            + request
                .chat_log_ids
                .iter()
                .flatten()
                .map(|id| id.len() + 3)
                .sum::<usize>();
        let call = Call::json(PATH_QUERY_RECENT_MESSAGES, request, true, capacity)?;
        self.inner
            .request_typed(&call)
            .await
            .map(|(_, value)| value)
            .map_err(|error| error.context("query recent messages"))
    }

    pub async fn get_rooms(&self) -> Result<RoomListResponse, Error> {
        self.inner.get(PATH_ROOMS).await
    }

    pub async fn get_members(&self, chat_id: i64) -> Result<MemberListResponse, Error> {
        let path = [
            PATH_ROOMS,
            "/",
            chat_id.format_into(&mut NumBuffer::new()),
            "/members",
        ]
        .concat();
        self.inner.get(&path).await
    }

    pub async fn get_members_with_profile_refresh(
        &self,
        chat_id: i64,
        profile_user_id: i64,
    ) -> Result<MemberListResponse, Error> {
        let path = [
            PATH_ROOMS,
            "/",
            chat_id.format_into(&mut NumBuffer::new()),
            "/members?profileUserId=",
            profile_user_id.format_into(&mut NumBuffer::new()),
        ]
        .concat();
        self.inner.get(&path).await
    }

    pub async fn get_room_events(
        &self,
        query: &RoomEventsQuery,
    ) -> Result<Vec<RoomEventRecord>, Error> {
        let mut after = NumBuffer::new();
        let mut before = NumBuffer::new();
        let mut limit = NumBuffer::new();
        let mut user = NumBuffer::new();
        let path = build_target(
            &[
                PATH_ROOMS,
                "/",
                query.chat_id.format_into(&mut NumBuffer::new()),
                "/events",
            ],
            &[
                (
                    "after",
                    query.after.map(|n| n.get().format_into(&mut after)),
                ),
                (
                    "before",
                    query.before.map(|n| n.get().format_into(&mut before)),
                ),
                ("eventType", query.event_type.as_deref()),
                (
                    "limit",
                    query.limit.map(|n| n.get().format_into(&mut limit)),
                ),
                ("order", query.descending.then_some("desc")),
                ("userId", query.user_id.map(|n| n.format_into(&mut user))),
            ],
        );
        self.inner.get(&path).await
    }

    pub async fn search_nickname_history_exact(
        &self,
        chat_id: i64,
        name: &str,
        limit: Option<NonZeroU32>,
    ) -> Result<NicknameHistorySearchResponse, Error> {
        let mut digits = NumBuffer::new();
        let path = build_target(
            &[
                PATH_ROOMS,
                "/",
                chat_id.format_into(&mut NumBuffer::new()),
                "/nickname-history/search",
            ],
            &[
                ("limit", limit.map(|n| n.get().format_into(&mut digits))),
                ("match", Some("exact")),
                ("name", Some(name.trim())),
            ],
        );
        self.inner.get(&path).await
    }

    pub async fn fetch_media_chunk(
        &self,
        request: &MediaChunkRequest,
    ) -> Result<MediaChunkResponse, Error> {
        self.inner.check_open()?;
        let normalized = media::normalize_request(Cow::Borrowed(request))
            .map_err(|error| error.context("validate media chunk request"))?;
        let capacity = 216
            + normalized.message_id().len()
            + normalized.chat_id().len()
            + normalized.chat_log_id().len();
        let call = Call::json(media::PATH_MEDIA_CHUNK, normalized.as_ref(), true, capacity)?;
        let limit = usize::try_from(normalized.length())
            .map_err(|_| Error::invalid_input("invalid media length"))?;
        let response = self
            .inner
            .request_media(&call, limit)
            .await
            .map_err(|error| error.context("fetch iris media chunk"))?;
        media::validate_response(&response, &normalized)
            .map_err(|error| error.context("validate iris media chunk response"))?;
        Ok(response)
    }

    pub async fn ping(&self) -> Result<(), Error> {
        self.inner.check_open()?;
        let inner = &self.inner;
        let deadline = Instant::now() + PING_TIMEOUT.min(inner.timeout);
        inner
            .check_probe_route(&Method::GET, PATH_READY)
            .map_err(|error| error.context("ping"))?;
        let request = Outgoing::get(PATH_READY);
        let incoming = inner
            .transport
            .send(&inner.base, request, deadline)
            .await
            .map_err(|cause| {
                Error::transport(TransportError::new(
                    "ping",
                    &format!("{}{PATH_READY}", inner.base.as_str()),
                    true,
                    Some(cause),
                ))
            })?;
        if incoming.status != 200 {
            let failure = exchange::read_error_response(PATH_READY, incoming, deadline).await;
            return Err(Error::http(failure).context("ping"));
        }
        drain_ping_body(incoming.body, deadline).await;
        Ok(())
    }
}

async fn drain_ping_body(mut body: Body, deadline: Instant) {
    let mut drained = 0;
    while drained < PING_DRAIN_MAX_BYTES {
        match tokio::time::timeout_at(deadline, body.next()).await {
            Ok(Ok(Some(chunk))) => drained += chunk.len(),
            Ok(Ok(None) | Err(_)) | Err(_) => return,
        }
    }
}
