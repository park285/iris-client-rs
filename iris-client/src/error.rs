#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sentinel {
    Retryable,
    Permanent,
    AuthFailed,
    RateLimited,
    Transport,
    H3EgressDenied,
    NotSent,
    ResponseTooLarge,
    ResponseDrainTimeout,
    UnexpectedResponseBytes,
    ReplyStatusIdentityMismatch,
    Http1ProbeOnly,
    DuplicateQueryKey,
    DeadlineExceeded,
    MissingH3CaCertFile,
    Closed,
}

impl Sentinel {
    pub(crate) const fn text(self) -> &'static str {
        match self {
            Self::Retryable => "iris: retryable error",
            Self::Permanent => "iris: permanent error",
            Self::AuthFailed => "iris: authentication failed",
            Self::RateLimited => "iris: rate limited",
            Self::Transport => "iris: transport error",
            Self::H3EgressDenied => "iris: H3 egress denied",
            Self::NotSent => "iris: request not sent",
            Self::ResponseTooLarge => "iris: response body exceeds maximum allowed size",
            Self::ResponseDrainTimeout => "iris: response body drain timed out",
            Self::UnexpectedResponseBytes => "iris: unexpected bytes after JSON response",
            Self::ReplyStatusIdentityMismatch => {
                "reply status response identifies a different request"
            }
            Self::Http1ProbeOnly => {
                "iris: http1 transport is limited to loopback GET /health and /ready probes"
            }
            Self::DuplicateQueryKey => "iris: request target repeats a decoded query key",
            Self::DeadlineExceeded => "iris: deadline exceeded",
            Self::MissingH3CaCertFile => "iris: H3 CA cert file is required",
            Self::Closed => "iris: client is closed",
        }
    }

    const fn blocks_transport_retry(self) -> bool {
        match self {
            Self::Permanent
            | Self::AuthFailed
            | Self::H3EgressDenied
            | Self::ResponseTooLarge
            | Self::UnexpectedResponseBytes
            | Self::ReplyStatusIdentityMismatch
            | Self::Http1ProbeOnly
            | Self::DuplicateQueryKey
            | Self::MissingH3CaCertFile
            | Self::Closed => true,
            Self::Retryable
            | Self::RateLimited
            | Self::Transport
            | Self::NotSent
            | Self::ResponseDrainTimeout
            | Self::DeadlineExceeded => false,
        }
    }
}

pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH: &str =
    "CLIENT_REQUEST_ID_PAYLOAD_MISMATCH";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED: &str = "CLIENT_REQUEST_ID_FAILED";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN: &str =
    "CLIENT_REQUEST_ID_OUTCOME_UNKNOWN";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS: &str =
    "CLIENT_REQUEST_ID_ALREADY_EXISTS";

pub const AUTH_EPOCH_MISMATCH_CODE: &str = "AUTH_EPOCH_MISMATCH";

#[derive(Clone, PartialEq, Eq)]
pub struct HttpError {
    pub status: u16,
    pub url: String,
    pub retry_after: Option<Duration>,
    pub body: String,
    pub(crate) code: Option<String>,
}

impl HttpError {
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    fn is(&self, target: Sentinel) -> bool {
        if self.status == 401 && self.code() == Some(AUTH_EPOCH_MISMATCH_CODE) {
            return matches!(target, Sentinel::Retryable | Sentinel::NotSent);
        }
        match target {
            Sentinel::Retryable => self.status >= 500 || self.status == 429,
            Sentinel::Permanent => (400..500).contains(&self.status) && self.status != 429,
            Sentinel::AuthFailed => self.status == 401 || self.status == 403,
            Sentinel::RateLimited => self.status == 429,
            _ => false,
        }
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let url = redacted_url(&self.url);
        let target = if url.is_empty() { "request" } else { &url };
        let body = crate::redact::redact(&self.body);
        if body.is_empty() {
            write!(f, "iris {target} returned {}", self.status)
        } else {
            write!(f, "iris {target} returned {}: {body}", self.status)
        }
    }
}

impl fmt::Debug for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpError")
            .field("status", &self.status)
            .field("url", &redacted_url(&self.url))
            .field("code", &self.code)
            .field("body", &crate::redact::redact(&self.body))
            .finish_non_exhaustive()
    }
}

impl std::error::Error for HttpError {}

#[derive(Clone)]
pub struct TransportError {
    pub op: String,
    pub url: String,
    pub idempotent: bool,
    pub(crate) cause: Option<Error>,
}

impl TransportError {
    fn is(&self, target: Sentinel) -> bool {
        let cause_is = |sentinel| self.cause.as_ref().is_some_and(|cause| cause.is(sentinel));
        let not_sent = cause_is(Sentinel::NotSent);
        match target {
            Sentinel::Transport => !not_sent,
            Sentinel::Permanent => cause_is(Sentinel::ReplyStatusIdentityMismatch),
            Sentinel::Retryable => {
                (not_sent || self.idempotent)
                    && !self
                        .cause
                        .as_ref()
                        .is_some_and(Error::blocks_transport_retry)
            }
            _ => false,
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let joined = format!("{} {}", self.op.trim(), redacted_url(&self.url));
        let prefix = match joined.trim() {
            "" => "transport",
            prefix => prefix,
        };
        write!(f, "iris transport {prefix}")
    }
}

impl fmt::Debug for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportError")
            .field("op", &self.op)
            .field("url", &redacted_url(&self.url))
            .field("idempotent", &self.idempotent)
            .field("cause", &self.cause)
            .finish()
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_ref().map(Error::as_source)
    }
}

type Foreign = Arc<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
enum Node {
    Sentinel(Sentinel),
    Message(String),
    Caused {
        message: String,
        cause: Foreign,
    },
    Foreign(Foreign),
    Wrap {
        message: String,
        sources: Vec<Error>,
    },
    Context {
        prefix: String,
        inner: Error,
    },
    Http(HttpError),
    Transport(TransportError),
}

#[derive(Clone)]
pub struct Error {
    node: Box<Node>,
}

impl Error {
    pub(crate) fn sentinel(sentinel: Sentinel) -> Self {
        Self::from_node(Node::Sentinel(sentinel))
    }

    pub(crate) fn message(message: impl Into<String>) -> Self {
        Self::from_node(Node::Message(message.into()))
    }

    pub(crate) fn caused(
        message: impl Into<String>,
        cause: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::from_node(Node::Caused {
            message: message.into(),
            cause: Arc::new(cause),
        })
    }

    pub(crate) fn foreign(cause: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::from_node(Node::Foreign(Arc::new(cause)))
    }

    pub(crate) fn wrap(message: impl Into<String>, sources: Vec<Self>) -> Self {
        Self::from_node(Node::Wrap {
            message: message.into(),
            sources,
        })
    }

    pub(crate) fn not_sent(message: &str, sources: Vec<Self>) -> Self {
        let mut all = vec![Self::sentinel(Sentinel::NotSent)];
        all.extend(sources);
        Self::wrap(format!("{}: {message}", Sentinel::NotSent.text()), all)
    }

    pub(crate) fn context(self, prefix: &str) -> Self {
        Self::from_node(Node::Context {
            prefix: prefix.to_owned(),
            inner: self,
        })
    }

    pub(crate) fn http(error: HttpError) -> Self {
        Self::from_node(Node::Http(error))
    }

    pub(crate) fn transport(error: TransportError) -> Self {
        Self::from_node(Node::Transport(error))
    }

    fn as_source(&self) -> &(dyn std::error::Error + 'static) {
        match &*self.node {
            Node::Foreign(cause) => &**cause,
            _ => self,
        }
    }

    fn from_node(node: Node) -> Self {
        Self {
            node: Box::new(node),
        }
    }

    pub(crate) fn is(&self, target: Sentinel) -> bool {
        if target == Sentinel::Retryable && self.blocks_transport_retry() {
            return false;
        }
        let matched = match &*self.node {
            Node::Sentinel(sentinel) => *sentinel == target,
            Node::Http(error) => error.is(target),
            Node::Transport(error) => error.is(target),
            Node::Message(_)
            | Node::Caused { .. }
            | Node::Foreign(_)
            | Node::Wrap { .. }
            | Node::Context { .. } => false,
        };
        matched || self.children().iter().any(|child| child.is(target))
    }

    fn blocks_transport_retry(&self) -> bool {
        let blocked = match &*self.node {
            Node::Sentinel(sentinel) => sentinel.blocks_transport_retry(),
            Node::Http(error) => !error.is(Sentinel::Retryable),
            Node::Transport(error) => error.is(Sentinel::Permanent),
            Node::Message(_)
            | Node::Caused { .. }
            | Node::Foreign(_)
            | Node::Wrap { .. }
            | Node::Context { .. } => false,
        };
        blocked || self.children().iter().any(Self::blocks_transport_retry)
    }

    fn children(&self) -> &[Self] {
        match &*self.node {
            Node::Wrap { sources, .. } => sources,
            Node::Transport(error) => error.cause.as_slice(),
            Node::Context { inner, .. } => std::slice::from_ref(inner),
            Node::Sentinel(_)
            | Node::Message(_)
            | Node::Caused { .. }
            | Node::Foreign(_)
            | Node::Http(_) => &[],
        }
    }

    pub fn is_retryable(&self) -> bool {
        self.is(Sentinel::Retryable)
    }

    pub fn is_closed(&self) -> bool {
        self.is(Sentinel::Closed)
    }

    pub fn is_permanent(&self) -> bool {
        self.is(Sentinel::Permanent)
    }

    pub fn is_auth_failed(&self) -> bool {
        self.is(Sentinel::AuthFailed)
    }

    pub fn is_rate_limited(&self) -> bool {
        self.is(Sentinel::RateLimited)
    }

    pub fn is_transport(&self) -> bool {
        self.is(Sentinel::Transport)
    }

    pub fn is_not_sent(&self) -> bool {
        self.is(Sentinel::NotSent)
    }

    pub fn is_response_too_large(&self) -> bool {
        self.is(Sentinel::ResponseTooLarge)
    }

    pub fn is_h3_egress_denied(&self) -> bool {
        self.is(Sentinel::H3EgressDenied)
    }

    pub fn http_error(&self) -> Option<&HttpError> {
        match &*self.node {
            Node::Http(error) => Some(error),
            _ => self.children().iter().find_map(Self::http_error),
        }
    }

    pub fn transport_error(&self) -> Option<&TransportError> {
        match &*self.node {
            Node::Transport(error) => Some(error),
            _ => self.children().iter().find_map(Self::transport_error),
        }
    }

    pub fn http_error_code(&self) -> Option<&str> {
        self.http_error().and_then(HttpError::code)
    }

    pub fn client_request_id_conflict_code(&self) -> Option<&str> {
        let error = self.http_error()?;
        if error.status != 409 {
            return None;
        }
        [
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
            HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
        ]
        .into_iter()
        .find(|code| error.code() == Some(*code))
    }

    pub fn is_pre_handoff_client_request_id_conflict(&self) -> bool {
        self.client_request_id_conflict_code() == Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED)
    }

    pub fn is_unrecoverable_client_request_id_conflict(&self) -> bool {
        self.client_request_id_conflict_code().is_some()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.node {
            Node::Sentinel(sentinel) => f.write_str(sentinel.text()),
            Node::Message(message) | Node::Caused { message, .. } | Node::Wrap { message, .. } => {
                f.write_str(message)
            }
            Node::Context { prefix, .. } => f.write_str(prefix),
            Node::Foreign(cause) => cause.fmt(f),
            Node::Http(error) => error.fmt(f),
            Node::Transport(error) => error.fmt(f),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("message", &chain_text(self))
            .field("retryable", &self.is_retryable())
            .field("not_sent", &self.is_not_sent())
            .field("transport", &self.is_transport())
            .finish()
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &*self.node {
            Node::Caused { cause, .. } => Some(&**cause),
            Node::Foreign(cause) => cause.source(),
            Node::Context { inner, .. } => Some(inner.as_source()),
            Node::Transport(error) => error.cause.as_ref().map(Self::as_source),
            Node::Wrap { sources, .. } => sources
                .iter()
                .find(|child| !matches!(*child.node, Node::Sentinel(_)))
                .map(Self::as_source),
            Node::Sentinel(_) | Node::Message(_) | Node::Http(_) => None,
        }
    }
}

pub fn chain_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

pub fn redacted_url(raw: &str) -> String {
    let target = raw.trim();
    if target.is_empty() {
        return String::new();
    }
    let without_fragment = target.split_once('#').map_or(target, |(head, _)| head);
    let without_query = without_fragment
        .split_once('?')
        .map_or(without_fragment, |(head, _)| head);
    let stripped = strip_userinfo(without_query);
    if stripped.trim().is_empty() {
        if target.contains(['?', '#', '@']) {
            return "request".to_owned();
        }
        return target.to_owned();
    }
    stripped
}

fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}{path}")
}
