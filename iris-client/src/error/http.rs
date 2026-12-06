use std::fmt;
use std::time::Duration;

use crate::redact::{redact, redacted_url};

pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH: &str =
    "CLIENT_REQUEST_ID_PAYLOAD_MISMATCH";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED: &str = "CLIENT_REQUEST_ID_FAILED";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN: &str =
    "CLIENT_REQUEST_ID_OUTCOME_UNKNOWN";
pub const HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS: &str =
    "CLIENT_REQUEST_ID_ALREADY_EXISTS";

pub const AUTH_EPOCH_MISMATCH_CODE: &str = "AUTH_EPOCH_MISMATCH";

#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpError {
    status: u16,
    url: String,
    retry_after: Option<Duration>,
    body: String,
    code: Option<String>,
    message: Option<String>,
}

impl HttpError {
    pub fn new(status: u16, url: &str, body: &str) -> Self {
        Self {
            status,
            url: redacted_url(url),
            retry_after: None,
            body: redact(body),
            code: None,
            message: None,
        }
    }

    #[must_use]
    pub const fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }

    #[must_use]
    pub fn with_code(mut self, code: Option<String>) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn with_message(mut self, message: Option<String>) -> Self {
        self.message = message.map(|text| redact(&text));
        self
    }

    pub const fn status(&self) -> u16 {
        self.status
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub const fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub(crate) fn is_epoch_mismatch(&self) -> bool {
        self.status == 401 && self.code() == Some(AUTH_EPOCH_MISMATCH_CODE)
    }

    pub(crate) fn is_retryable(&self) -> bool {
        self.is_epoch_mismatch() || self.status >= 500 || self.status == 429
    }

    pub(crate) fn is_permanent(&self) -> bool {
        !self.is_epoch_mismatch() && (400..500).contains(&self.status) && self.status != 429
    }

    pub(crate) fn is_auth_failed(&self) -> bool {
        !self.is_epoch_mismatch() && (self.status == 401 || self.status == 403)
    }

    pub(crate) const fn is_rate_limited(&self) -> bool {
        self.status == 429
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let target = if self.url.is_empty() {
            "request"
        } else {
            &self.url
        };
        if self.body.is_empty() {
            write!(f, "iris {target} returned {}", self.status)
        } else {
            write!(f, "iris {target} returned {}: {}", self.status, self.body)
        }
    }
}

impl fmt::Debug for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpError")
            .field("status", &self.status)
            .field("url", &self.url)
            .field("code", &self.code)
            .field("message", &self.message)
            .field("body", &self.body)
            .finish_non_exhaustive()
    }
}

impl std::error::Error for HttpError {}

#[derive(Clone)]
#[non_exhaustive]
pub struct TransportError {
    op: String,
    url: String,
    idempotent: bool,
    cause: Option<Box<super::Error>>,
}

impl TransportError {
    pub fn new(
        op: impl Into<String>,
        url: &str,
        idempotent: bool,
        cause: Option<super::Error>,
    ) -> Self {
        Self {
            op: op.into(),
            url: redacted_url(url),
            idempotent,
            cause: cause.map(Box::new),
        }
    }

    pub fn op(&self) -> &str {
        &self.op
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub const fn idempotent(&self) -> bool {
        self.idempotent
    }

    pub fn cause(&self) -> Option<&super::Error> {
        self.cause.as_deref()
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let joined = format!("{} {}", self.op.trim(), self.url);
        let prefix = match joined.trim() {
            "" => "transport",
            prefix => prefix,
        };
        match &self.cause {
            Some(cause) => write!(f, "iris transport {prefix}: {cause}"),
            None => write!(f, "iris transport {prefix}"),
        }
    }
}

impl fmt::Debug for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportError")
            .field("op", &self.op)
            .field("url", &self.url)
            .field("idempotent", &self.idempotent)
            .field("cause", &self.cause)
            .finish_non_exhaustive()
    }
}

impl std::error::Error for TransportError {}
