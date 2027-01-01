pub mod http;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt::{self, Write};
use std::sync::Arc;

pub use self::http::{
    AUTH_EPOCH_MISMATCH_CODE, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError,
    REPLY_FAILURE_REASON_ROOM_NOT_JOINED, ReplyConflict, TransportError,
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

    const fn with_cause(self, cause: Option<&Error>) -> Self {
        let Some(cause) = cause else {
            return self;
        };
        let mut flags = self.union(cause.flags);
        if flags.has(Self::NOT_SENT) {
            flags = flags.without(Self::TRANSPORT);
        }
        if flags.has(Self::BLOCKS_RETRY) {
            flags = flags.without(Self::RETRYABLE);
        }
        flags
    }
}

#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorKind {
    #[error("{0}")]
    Http(Box<HttpError>),
    #[error("{0}")]
    Transport(Box<TransportError>),
    #[error("{}", format_wrapped("iris: request not sent", message, cause.as_deref()))]
    NotSent {
        message: String,
        cause: Option<Box<Error>>,
    },
    #[error("{}", format_wrapped("iris: client is closed", "", cause.as_deref()))]
    Closed { cause: Option<Box<Error>> },
    #[error("{}", format_wrapped("iris: H3 egress denied", "", cause.as_deref()))]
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
    #[error("iris: reply admission outcome unknown: invalid {0}")]
    InvalidReplyReceipt(&'static str),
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

const fn format_wrapped(fallback: &str, message: &str, cause: Option<&Error>) -> impl fmt::Display {
    fmt::from_fn(move |f| match (message.is_empty(), cause) {
        (true, None) => f.write_str(fallback),
        (false, None) => write!(f, "{fallback}: {message}"),
        (true, Some(cause)) => fmt::Display::fmt(cause, f),
        (false, Some(cause)) => write!(f, "{message}: {cause}"),
    })
}

const fn format_too_large(limit: Option<usize>) -> impl fmt::Display {
    fmt::from_fn(move |f| {
        f.write_str("iris: response body exceeds maximum allowed size")?;
        if let Some(limit) = limit {
            write!(f, " (limit {limit} bytes)")?;
        }
        Ok(())
    })
}

impl ErrorKind {
    fn flags(&self) -> Flags {
        match self {
            Self::Http(error) => http_flags(error),
            Self::Transport(error) => transport_flags(error),
            Self::NotSent { cause, .. } => Flags::NOT_SENT.with_cause(cause.as_deref()),
            Self::Closed { cause } => Flags::CLOSED
                .union(Flags::BLOCKS_RETRY)
                .with_cause(cause.as_deref()),
            Self::H3EgressDenied { not_sent, cause } => {
                let mut flags = Flags::H3_EGRESS_DENIED.union(Flags::BLOCKS_RETRY);
                if *not_sent {
                    flags = flags.union(Flags::NOT_SENT);
                }
                flags.with_cause(cause.as_deref())
            }
            Self::DeadlineExceeded => Flags::DEADLINE_EXCEEDED,
            Self::Http1ProbeOnly => Flags::HTTP1_PROBE_ONLY.union(Flags::BLOCKS_RETRY),
            Self::MissingH3CaCertFile
            | Self::DuplicateQueryKey
            | Self::UnexpectedResponseBytes
            | Self::InvalidReplyReceipt(_) => Flags::BLOCKS_RETRY,
            Self::ResponseTooLarge { .. } => Flags::RESPONSE_TOO_LARGE.union(Flags::BLOCKS_RETRY),
            Self::ReplyStatusIdentityMismatch | Self::Permanent => {
                Flags::PERMANENT.union(Flags::BLOCKS_RETRY)
            }
            Self::Retryable => Flags::RETRYABLE,
            Self::AuthFailed => Flags::AUTH_FAILED.union(Flags::BLOCKS_RETRY),
            Self::RateLimited => Flags::RATE_LIMITED,
            Self::ResponseDrainTimeout
            | Self::InvalidInput(_)
            | Self::Json(_)
            | Self::Message(_)
            | Self::Caused { .. }
            | Self::Foreign(_) => Flags::EMPTY,
        }
    }
}

fn http_flags(error: &HttpError) -> Flags {
    if error.is_epoch_mismatch() {
        return Flags::RETRYABLE.union(Flags::NOT_SENT);
    }
    let permanent = Flags::PERMANENT.union(Flags::BLOCKS_RETRY);
    match error.status() {
        401 | 403 => permanent.union(Flags::AUTH_FAILED),
        429 => Flags::RETRYABLE.union(Flags::RATE_LIMITED),
        400..=499 => permanent,
        500.. => Flags::RETRYABLE,
        _ => Flags::BLOCKS_RETRY,
    }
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

#[derive(Clone, Debug, thiserror::Error)]
pub struct Error {
    context: Vec<Cow<'static, str>>,
    flags: Flags,
    kind: ErrorKind,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for prefix in self.context.iter().rev() {
            f.write_str(prefix)?;
            f.write_str(": ")?;
        }
        fmt::Display::fmt(&self.kind, f)
    }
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
        self.context.push(Cow::Owned(prefix.into()));
        self
    }

    #[must_use]
    pub(crate) fn static_context(mut self, prefix: &'static str) -> Self {
        self.context.push(Cow::Borrowed(prefix));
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

    pub fn reply_conflict(&self) -> Option<ReplyConflict> {
        match self.kind() {
            ErrorKind::Http(error) => error.reply_conflict(),
            _ => None,
        }
    }

    pub fn is_reissuable_reply(&self) -> bool {
        self.reply_conflict()
            .is_some_and(ReplyConflict::is_reissuable)
    }

    pub fn is_invalid_reply_receipt(&self) -> bool {
        matches!(self.kind(), ErrorKind::InvalidReplyReceipt(_))
            || self.transport_error().is_some_and(|transport| {
                transport.url() == crate::paths::PATH_REPLY
                    && matches!(
                        transport.cause().map(Self::kind),
                        Some(
                            ErrorKind::Json(_)
                                | ErrorKind::UnexpectedResponseBytes
                                | ErrorKind::ResponseTooLarge { .. }
                        )
                    )
            })
    }
}

pub fn chain_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        write!(text, ": {cause}").expect("format error source");
        source = cause.source();
    }
    text
}
