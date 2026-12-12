mod epoch;
mod exchange;
mod retry_after;
mod send;
#[cfg(test)]
mod tests;

use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::Method;
use serde::Serialize;
use tokio::time::Instant;

use self::epoch::Epoch;
use self::exchange::Prepared;
use crate::endpoint::{self, BaseEndpoint};
use crate::error::{Error, ErrorKind, TransportError, redacted_url};
use crate::hmac::{Signer, encode_query_component, sha256_hex};
use crate::media;
use crate::transport::{
    Body, DialGuard, H3Settings, H3Transport, Http1Transport, Outgoing, Transport,
};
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
const CONTENT_TYPE_JSON: &str = "application/json";
const MIME_IMAGE_PNG: &str = "image/png";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransportKind {
    #[default]
    H3,
    Http1,
}

impl TransportKind {
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value.trim().to_ascii_lowercase().as_str() {
            "h3" => Ok(Self::H3),
            "http1" => Ok(Self::Http1),
            _ => Err(Error::invalid_input(format!(
                "iris: unsupported transport {value:?} (want h3 or http1)"
            ))),
        }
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
        let transport = self
            .select_transport(&base)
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

    fn select_transport(&self, base: &BaseEndpoint) -> Result<Transport, Error> {
        match self.transport {
            TransportKind::Http1 => {
                if !crate::transport::is_loopback_host(base.hostname()) {
                    return Err(Error::from_kind(ErrorKind::Http1ProbeOnly));
                }
                if base.scheme() != "http" {
                    return Err(Error::invalid_input(
                        "iris: http1 transport requires an http base URL",
                    ));
                }
                Ok(Transport::Http1(Http1Transport))
            }
            TransportKind::H3 => {
                if base.scheme() != "https" {
                    return Err(Error::invalid_input(format!(
                        "iris: h3 transport requires https base URL, got {}",
                        base.scheme()
                    )));
                }
                let settings = H3Settings {
                    ca_file: self.h3_ca_cert_file.as_deref(),
                    server_name: self.h3_server_name.as_deref(),
                    guard: self.h3_dial_guard.clone(),
                };
                H3Transport::new(settings, base)
                    .map(|transport| Transport::H3(Box::new(transport)))
                    .map_err(|error| error.context("build h3 transport"))
            }
        }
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
        self.transport.close().await;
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

pub fn validate_client_request_id(id: &str) -> Result<(), Error> {
    let id = id.trim();
    let valid = (CLIENT_REQUEST_ID_MIN..=CLIENT_REQUEST_ID_MAX).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'));
    if valid {
        return Ok(());
    }
    Err(Error::invalid_input(
        "iris: clientRequestId must be 8..160 ASCII bytes using [A-Za-z0-9._:-]",
    ))
}

fn safe_path_segment(label: &str, value: &str) -> Result<String, Error> {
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
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return Err(Error::invalid_input(format!(
            "iris: {label} must use only [A-Za-z0-9._:-]"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn canonical_query(path: &str, params: &[(&str, String)]) -> String {
    let mut pairs: Vec<String> = params
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                encode_query_component(key),
                encode_query_component(value)
            )
        })
        .collect();
    if pairs.is_empty() {
        return path.to_owned();
    }
    pairs.sort();
    format!("{path}?{}", pairs.join("&"))
}

fn json_prepared(path: &str, body: &impl Serialize) -> Result<Prepared, Error> {
    let payload = serde_json::to_vec(body)
        .map_err(|error| Error::caused(format!("post {path}: encode request body"), error))?;
    Ok(Prepared {
        method: Method::POST,
        path: path.to_owned(),
        body_sha256: sha256_hex(&payload),
        body: vec![Bytes::from(payload)],
        content_type: Some(CONTENT_TYPE_JSON.to_owned()),
    })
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
        if matches!(self.inner.transport, Transport::Http1(_)) {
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
    pub async fn get_reply_status(&self, request_id: &str) -> Result<ReplyStatusSnapshot, Error> {
        self.inner.check_open()?;
        let segment = safe_path_segment("request ID", request_id)
            .map_err(|error| error.context("get reply status"))?;
        let path = format!("{PATH_REPLY_STATUS}/{segment}");
        let snapshot: ReplyStatusSnapshot = self.inner.get(&path).await?;
        if snapshot.request_id != request_id.trim() {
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
        let prepared = json_prepared(PATH_QUERY_MEMBER_STATS, request)?;
        self.inner
            .post_reply(&prepared, true)
            .await
            .map_err(|error| error.context("query member stats"))
    }

    pub async fn query_recent_messages(
        &self,
        request: &QueryRecentMessagesRequest,
    ) -> Result<RecentMessagesResponse, Error> {
        self.inner.check_open()?;
        let prepared = json_prepared(PATH_QUERY_RECENT_MESSAGES, request)?;
        self.inner
            .post_reply(&prepared, true)
            .await
            .map_err(|error| error.context("query recent messages"))
    }

    pub async fn get_rooms(&self) -> Result<RoomListResponse, Error> {
        self.inner.get(PATH_ROOMS).await
    }

    pub async fn get_members(&self, chat_id: i64) -> Result<MemberListResponse, Error> {
        self.inner
            .get(&format!("{PATH_ROOMS}/{chat_id}/members"))
            .await
    }

    pub async fn get_members_with_profile_refresh(
        &self,
        chat_id: i64,
        profile_user_id: i64,
    ) -> Result<MemberListResponse, Error> {
        let params = [("profileUserId", profile_user_id.to_string())];
        let path = canonical_query(&format!("{PATH_ROOMS}/{chat_id}/members"), &params);
        self.inner.get(&path).await
    }

    pub async fn get_room_events(
        &self,
        query: &RoomEventsQuery,
    ) -> Result<Vec<RoomEventRecord>, Error> {
        let mut params = Vec::new();
        if let Some(limit) = query.limit {
            params.push(("limit", limit.to_string()));
        }
        if let Some(after) = query.after {
            params.push(("after", after.to_string()));
        }
        if let Some(before) = query.before {
            params.push(("before", before.to_string()));
        }
        if let Some(event_type) = &query.event_type {
            params.push(("eventType", event_type.clone()));
        }
        if let Some(user_id) = query.user_id {
            params.push(("userId", user_id.to_string()));
        }
        if query.descending {
            params.push(("order", "desc".to_owned()));
        }
        let path = canonical_query(&format!("{PATH_ROOMS}/{}/events", query.chat_id), &params);
        self.inner.get(&path).await
    }

    pub async fn search_nickname_history_exact(
        &self,
        chat_id: i64,
        name: &str,
        limit: Option<NonZeroU32>,
    ) -> Result<NicknameHistorySearchResponse, Error> {
        let mut params = vec![
            ("match", "exact".to_owned()),
            ("name", name.trim().to_owned()),
        ];
        if let Some(limit) = limit {
            params.push(("limit", limit.to_string()));
        }
        let path = canonical_query(
            &format!("{PATH_ROOMS}/{chat_id}/nickname-history/search"),
            &params,
        );
        self.inner.get(&path).await
    }

    pub async fn fetch_media_chunk(
        &self,
        request: &MediaChunkRequest,
    ) -> Result<MediaChunkResponse, Error> {
        self.inner.check_open()?;
        let normalized = media::normalize_request(request)
            .map_err(|error| error.context("validate media chunk request"))?;
        let prepared = json_prepared(media::PATH_MEDIA_CHUNK, &normalized)?;
        let response: MediaChunkResponse = self
            .inner
            .post_strict(&prepared)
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
        let request = Outgoing {
            method: Method::GET,
            target: PATH_READY.to_owned(),
            headers: http::HeaderMap::new(),
            body: Vec::new(),
        };
        let incoming = exchange::bounded(
            deadline,
            inner.transport.send(&inner.base, &request, deadline),
        )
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
