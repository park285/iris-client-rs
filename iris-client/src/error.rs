mod http;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

pub use self::http::{
    AUTH_EPOCH_MISMATCH_CODE, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, TransportError,
};
pub use crate::redact::redacted_url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags(u16);

impl Flags {
    const EMPTY: Self = Self(0);
    const RETRYABLE: Self = Self(1 << 0);
    const PERMANENT: Self = Self(1 << 1);
    const AUTH_FAILED: Self = Self(1 << 2);
    const RATE_LIMITED: Self = Self(1 << 3);
    const TRANSPORT: Self = Self(1 << 4);
    const NOT_SENT: Self = Self(1 << 5);
    const CLOSED: Self = Self(1 << 6);
    const H3_EGRESS_DENIED: Self = Self(1 << 7);
    const RESPONSE_TOO_LARGE: Self = Self(1 << 8);
    const DEADLINE_EXCEEDED: Self = Self(1 << 9);
    const HTTP1_PROBE_ONLY: Self = Self(1 << 10);
    const BLOCKS_RETRY: Self = Self(1 << 11);

    const fn has(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }

    const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    const fn without(self, flag: Self) -> Self {
        Self(self.0 & !flag.0)
    }
}

#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorKind {
    #[error("{0}")]
    Http(Box<HttpError>),
    #[error("{0}")]
    Transport(Box<TransportError>),
    #[error("{}", format_optional_cause("iris: request not sent", message, cause.as_deref()))]
    NotSent {
        message: String,
        cause: Option<Box<Error>>,
    },
    #[error("{}", format_optional_cause("iris: client is closed", "", cause.as_deref()))]
    Closed { cause: Option<Box<Error>> },
    #[error("{}", format_egress_denied(*not_sent, cause.as_deref()))]
    H3EgressDenied {
        not_sent: bool,
        cause: Option<Box<Error>>,
    },
    #[error("iris: deadline exceeded")]
    DeadlineExceeded,
    #[error("iris: http1 transport is limited to loopback GET /health and /ready probes")]
    Http1ProbeOnly,
    #[error("iris: H3 CA cert file is required")]
    MissingH3CaCertFile,
    #[error("iris: request target repeats a decoded query key")]
    DuplicateQueryKey,
    #[error("{}", format_too_large(*limit))]
    ResponseTooLarge { limit: Option<usize> },
    #[error("iris: response body drain timed out")]
    ResponseDrainTimeout,
    #[error("iris: unexpected bytes after JSON response")]
    UnexpectedResponseBytes,
    #[error("reply status response identifies a different request")]
    ReplyStatusIdentityMismatch,
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    Json(jsonv::Invalid),
    #[error("iris: retryable error")]
    Retryable,
    #[error("iris: permanent error")]
    Permanent,
    #[error("iris: authentication failed")]
    AuthFailed,
    #[error("iris: rate limited")]
    RateLimited,
    #[error("{0}")]
    Message(String),
    #[error("{message}: {cause}")]
    Caused {
        message: String,
        cause: Arc<dyn std::error::Error + Send + Sync>,
    },
    #[error("{0}")]
    Foreign(Arc<dyn std::error::Error + Send + Sync>),
}

fn format_optional_cause(prefix: &str, message: &str, cause: Option<&Error>) -> String {
    let mut text = String::from(prefix);
    if !message.is_empty() {
        text.push_str(": ");
        text.push_str(message);
    }
    if let Some(cause) = cause {
        text.push_str(": ");
        text.push_str(&cause.to_string());
    }
    text
}

fn format_egress_denied(not_sent: bool, cause: Option<&Error>) -> String {
    let prefix = if not_sent {
        "iris: request not sent: iris: H3 egress denied"
    } else {
        "iris: H3 egress denied"
    };
    format_optional_cause(prefix, "", cause)
}

fn format_too_large(limit: Option<usize>) -> String {
    match limit {
        Some(limit) => {
            format!("iris: response body exceeds maximum allowed size (limit {limit} bytes)")
        }
        None => "iris: response body exceeds maximum allowed size".to_owned(),
    }
}

impl ErrorKind {
    fn flags(&self) -> Flags {
        match self {
            Self::Http(error) => http_flags(error),
            Self::Transport(error) => transport_flags(error),
            Self::NotSent { cause, .. } => {
                let inner = cause.as_deref().map_or(Flags::EMPTY, |item| item.flags);
                let combined = inner.without(Flags::TRANSPORT).union(Flags::NOT_SENT);
                if combined.has(Flags::BLOCKS_RETRY) {
                    combined.without(Flags::RETRYABLE)
                } else {
                    combined
                }
            }
            Self::Closed { cause } => cause
                .as_deref()
                .map_or(Flags::EMPTY, |item| item.flags)
                .union(Flags::CLOSED)
                .union(Flags::BLOCKS_RETRY)
                .without(Flags::RETRYABLE),
            Self::H3EgressDenied { not_sent, cause } => {
                let mut combined = cause
                    .as_deref()
                    .map_or(Flags::EMPTY, |item| item.flags)
                    .union(Flags::H3_EGRESS_DENIED)
                    .union(Flags::BLOCKS_RETRY)
                    .without(Flags::RETRYABLE);
                if *not_sent {
                    combined = combined.union(Flags::NOT_SENT).without(Flags::TRANSPORT);
                }
                combined
            }
            _ => leaf_flags(self),
        }
    }
}

fn http_flags(error: &HttpError) -> Flags {
    if error.is_epoch_mismatch() {
        return Flags::RETRYABLE.union(Flags::NOT_SENT);
    }
    let mut flags = Flags::EMPTY;
    if error.is_retryable() {
        flags = flags.union(Flags::RETRYABLE);
    } else {
        flags = flags.union(Flags::BLOCKS_RETRY);
    }
    if error.is_permanent() {
        flags = flags.union(Flags::PERMANENT);
    }
    if error.is_auth_failed() {
        flags = flags.union(Flags::AUTH_FAILED);
    }
    if error.is_rate_limited() {
        flags = flags.union(Flags::RATE_LIMITED);
    }
    flags
}

fn transport_flags(error: &TransportError) -> Flags {
    let cause = error.cause().map_or(Flags::EMPTY, |item| item.flags);
    let not_sent = cause.has(Flags::NOT_SENT);
    let blocks = cause.has(Flags::BLOCKS_RETRY);
    let mut flags = cause.without(Flags::TRANSPORT).without(Flags::RETRYABLE);
    if !not_sent {
        flags = flags.union(Flags::TRANSPORT);
    }
    if (not_sent || error.idempotent()) && !blocks {
        flags = flags.union(Flags::RETRYABLE);
    }
    flags
}

const fn leaf_flags(kind: &ErrorKind) -> Flags {
    match kind {
        ErrorKind::DeadlineExceeded => Flags::DEADLINE_EXCEEDED,
        ErrorKind::Http1ProbeOnly => Flags::HTTP1_PROBE_ONLY.union(Flags::BLOCKS_RETRY),
        ErrorKind::MissingH3CaCertFile
        | ErrorKind::DuplicateQueryKey
        | ErrorKind::UnexpectedResponseBytes => Flags::BLOCKS_RETRY,
        ErrorKind::ResponseTooLarge { .. } => Flags::RESPONSE_TOO_LARGE.union(Flags::BLOCKS_RETRY),
        ErrorKind::ReplyStatusIdentityMismatch | ErrorKind::Permanent => {
            Flags::PERMANENT.union(Flags::BLOCKS_RETRY)
        }
        ErrorKind::Retryable => Flags::RETRYABLE,
        ErrorKind::AuthFailed => Flags::AUTH_FAILED.union(Flags::BLOCKS_RETRY),
        ErrorKind::RateLimited => Flags::RATE_LIMITED,
        _ => Flags::EMPTY,
    }
}

struct ChainDisplay<'a>(&'a Error);

impl fmt::Display for ChainDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for prefix in self.0.context.iter().rev() {
            f.write_str(prefix)?;
            f.write_str(": ")?;
        }
        fmt::Display::fmt(&self.0.kind, f)
    }
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{}", ChainDisplay(self))]
pub struct Error {
    context: Vec<String>,
    flags: Flags,
    kind: ErrorKind,
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self {
            context: Vec::new(),
            flags: kind.flags(),
            kind,
        }
    }
}

impl Error {
    pub const fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    pub fn from_kind(kind: ErrorKind) -> Self {
        Self::from(kind)
    }

    pub fn message(message: impl Into<String>) -> Self {
        Self::from(ErrorKind::Message(message.into()))
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::from(ErrorKind::InvalidInput(message.into()))
    }

    pub fn caused(
        message: impl Into<String>,
        cause: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::from(ErrorKind::Caused {
            message: message.into(),
            cause: Arc::new(cause),
        })
    }

    pub fn foreign(cause: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::from(ErrorKind::Foreign(Arc::new(cause)))
    }

    pub fn http(error: HttpError) -> Self {
        Self::from(ErrorKind::Http(Box::new(error)))
    }

    pub fn transport(error: TransportError) -> Self {
        Self::from(ErrorKind::Transport(Box::new(error)))
    }

    pub(crate) fn not_sent(message: impl Into<String>, cause: Option<Self>) -> Self {
        Self::from(ErrorKind::NotSent {
            message: message.into(),
            cause: cause.map(Box::new),
        })
    }

    pub(crate) fn closed(cause: Option<Self>) -> Self {
        Self::from(ErrorKind::Closed {
            cause: cause.map(Box::new),
        })
    }

    pub(crate) fn h3_egress_denied(not_sent: bool, cause: Option<Self>) -> Self {
        Self::from(ErrorKind::H3EgressDenied {
            not_sent,
            cause: cause.map(Box::new),
        })
    }

    pub(crate) fn json(error: jsonv::Invalid) -> Self {
        Self::from(ErrorKind::Json(error))
    }

    #[must_use]
    pub fn context(mut self, prefix: impl Into<String>) -> Self {
        self.context.push(prefix.into());
        self
    }

    pub const fn is_retryable(&self) -> bool {
        self.flags.has(Flags::RETRYABLE)
    }

    pub const fn is_closed(&self) -> bool {
        self.flags.has(Flags::CLOSED)
    }

    pub const fn is_permanent(&self) -> bool {
        self.flags.has(Flags::PERMANENT)
    }

    pub const fn is_auth_failed(&self) -> bool {
        self.flags.has(Flags::AUTH_FAILED)
    }

    pub const fn is_rate_limited(&self) -> bool {
        self.flags.has(Flags::RATE_LIMITED)
    }

    pub const fn is_transport(&self) -> bool {
        self.flags.has(Flags::TRANSPORT)
    }

    pub const fn is_not_sent(&self) -> bool {
        self.flags.has(Flags::NOT_SENT)
    }

    pub const fn is_response_too_large(&self) -> bool {
        self.flags.has(Flags::RESPONSE_TOO_LARGE)
    }

    pub const fn is_h3_egress_denied(&self) -> bool {
        self.flags.has(Flags::H3_EGRESS_DENIED)
    }

    pub const fn is_deadline_exceeded(&self) -> bool {
        self.flags.has(Flags::DEADLINE_EXCEEDED)
    }

    pub const fn is_http1_probe_only(&self) -> bool {
        self.flags.has(Flags::HTTP1_PROBE_ONLY)
    }

    pub fn http_error(&self) -> Option<&HttpError> {
        match &self.kind {
            ErrorKind::Http(error) => Some(error),
            ErrorKind::NotSent {
                cause: Some(cause), ..
            }
            | ErrorKind::Closed { cause: Some(cause) }
            | ErrorKind::H3EgressDenied {
                cause: Some(cause), ..
            } => cause.http_error(),
            ErrorKind::Transport(error) => error.cause().and_then(Self::http_error),
            _ => None,
        }
    }

    pub fn transport_error(&self) -> Option<&TransportError> {
        match &self.kind {
            ErrorKind::Transport(error) => Some(error),
            ErrorKind::NotSent {
                cause: Some(cause), ..
            }
            | ErrorKind::Closed { cause: Some(cause) }
            | ErrorKind::H3EgressDenied {
                cause: Some(cause), ..
            } => cause.transport_error(),
            _ => None,
        }
    }

    pub fn http_error_code(&self) -> Option<&str> {
        self.http_error().and_then(HttpError::code)
    }

    pub fn client_request_id_conflict_code(&self) -> Option<&str> {
        let error = self.http_error()?;
        if error.status() != 409 {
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
