#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use aws_lc_rs::constant_time::verify_slices_are_equal;
use bytes::Bytes;
use http::request::Parts;
use http::{Method, Request, StatusCode, header};
use http_body::Body;
use httputil::ReadError;
use serde::Serialize;

use super::content_type;
use super::lifecycle::{Lifecycle, Slot};
use super::message::{Message, ParseFailure, WebhookRequest, build_message, parse_request};
use super::verify::{
    SignatureVersion, has_signature_headers, header_text, message_id_header, request_authority,
    request_target, signature_version, timestamp_within_replay_window, unique_value,
};
use crate::error::{Error, chain_text};
use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_NONCE, IRIS_SIGNATURE, IRIS_TIMESTAMP, Signer, WebhookTranscript,
    canonical_target, sha256_hex,
};

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

const DEFAULT_ADMIT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_NONCE_TIMEOUT: Duration = Duration::from_millis(200);
const DEFAULT_MAX_BODY_BYTES: u64 = 1 << 20;
const DEFAULT_REPLAY_WINDOW: Duration = Duration::from_mins(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Admission {
    Accepted,
    AlreadyAdmitted,
}

pub trait MessageAdmitter: Send + Sync {
    fn admit_message(
        &self,
        message: &Message,
        body: &Bytes,
    ) -> impl Future<Output = Result<Admission, BoxError>> + Send;
}

pub trait SetOnceNonceStore: Send + Sync {
    fn is_duplicate(
        &self,
        key: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, BoxError>> + Send;
}

pub trait Metrics: Send + Sync {
    fn observe_request(&self) {}
    fn observe_unauthorized(&self) {}
    fn observe_bad_request(&self) {}
    fn observe_duplicate(&self) {}
    fn observe_enqueue_failure(&self) {}
    fn observe_accepted(&self) {}
    fn observe_decode_latency(&self, _elapsed: Duration) {}
    fn observe_handler_duration(&self, _elapsed: Duration) {}
}

struct NoopMetrics;

impl Metrics for NoopMetrics {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureVersionDiagnostics {
    pub v3_validated: u64,
    pub unknown_rejected: u64,
    pub malformed_rejected: u64,
}

#[derive(Default)]
struct Diagnostics {
    v3_validated: AtomicU64,
    unknown_rejected: AtomicU64,
    malformed_rejected: AtomicU64,
}

impl Diagnostics {
    fn snapshot(&self) -> SignatureVersionDiagnostics {
        SignatureVersionDiagnostics {
            v3_validated: self.v3_validated.load(Ordering::Relaxed),
            unknown_rejected: self.unknown_rejected.load(Ordering::Relaxed),
            malformed_rejected: self.malformed_rejected.load(Ordering::Relaxed),
        }
    }
}

pub struct HandlerBuilder<A, N> {
    admitter: A,
    nonce_store: N,
    token: String,
    metrics: Box<dyn Metrics>,
    admit_timeout: Option<Duration>,
    nonce_timeout: Option<Duration>,
    max_body_bytes: u64,
}

impl<A, N> fmt::Debug for HandlerBuilder<A, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandlerBuilder")
            .field("admit_timeout", &self.admit_timeout)
            .field("nonce_timeout", &self.nonce_timeout)
            .field("max_body_bytes", &self.max_body_bytes)
            .finish_non_exhaustive()
    }
}

impl<A: MessageAdmitter, N: SetOnceNonceStore> HandlerBuilder<A, N> {
    #[must_use]
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = token.into();
        self
    }

    #[must_use]
    pub fn metrics(mut self, metrics: impl Metrics + 'static) -> Self {
        self.metrics = Box::new(metrics);
        self
    }

    #[must_use]
    pub const fn admit_timeout(mut self, timeout: Duration) -> Self {
        self.admit_timeout = Some(timeout);
        self
    }

    #[must_use]
    pub const fn without_admit_timeout(mut self) -> Self {
        self.admit_timeout = None;
        self
    }

    #[must_use]
    pub const fn nonce_timeout(mut self, timeout: Duration) -> Self {
        self.nonce_timeout = Some(timeout);
        self
    }

    #[must_use]
    pub const fn without_nonce_timeout(mut self) -> Self {
        self.nonce_timeout = None;
        self
    }

    #[must_use]
    pub const fn max_body_bytes(mut self, limit: u64) -> Self {
        self.max_body_bytes = if limit == 0 {
            DEFAULT_MAX_BODY_BYTES
        } else {
            limit
        };
        self
    }

    pub fn build(self) -> Result<Handler<A, N>, Error> {
        let token = self.token.trim();
        if token.is_empty() {
            return Err(Error::invalid_input("iris: webhook token is required"));
        }
        if self.admit_timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(Error::invalid_input(
                "iris: webhook admit_timeout must be positive",
            ));
        }
        if self.nonce_timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(Error::invalid_input(
                "iris: webhook nonce_timeout must be positive",
            ));
        }
        Ok(Handler {
            signer: Signer::new(token),
            replay_window: DEFAULT_REPLAY_WINDOW,
            admitter: self.admitter,
            nonce_store: self.nonce_store,
            metrics: self.metrics,
            admit_timeout: self.admit_timeout,
            nonce_timeout: self.nonce_timeout,
            max_body_bytes: self.max_body_bytes,
            lifecycle: Lifecycle::new(),
            diagnostics: Diagnostics::default(),
        })
    }
}

pub struct Handler<A, N> {
    signer: Signer,
    replay_window: Duration,
    admitter: A,
    nonce_store: N,
    metrics: Box<dyn Metrics>,
    admit_timeout: Option<Duration>,
    nonce_timeout: Option<Duration>,
    max_body_bytes: u64,
    lifecycle: Lifecycle,
    diagnostics: Diagnostics,
}

impl<A, N> fmt::Debug for Handler<A, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handler")
            .field("replay_window", &self.replay_window)
            .field("admit_timeout", &self.admit_timeout)
            .field("nonce_timeout", &self.nonce_timeout)
            .field("max_body_bytes", &self.max_body_bytes)
            .finish_non_exhaustive()
    }
}

struct SignedHeaders<'a> {
    timestamp: &'a str,
    nonce: &'a str,
    signature: &'a str,
    body_sha256: &'a str,
    target: String,
    message_id: &'a str,
}

enum NonceOutcome {
    Accept,
    Reject,
    Unavailable,
    Closed,
}

enum Outcome<'a> {
    Accept(Slot<'a>),
    Reject,
    Unavailable,
    Closed,
}

fn error_chain<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(error), |error| error.source())
}

fn is_timeout(error: &(dyn std::error::Error + 'static)) -> bool {
    error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::TimedOut)
        || error
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_timeout)
        || error
            .downcast_ref::<iris_h3::Error>()
            .is_some_and(|h3| h3.kind() == iris_h3::Kind::TimedOut)
}

fn status_for_body_error<E: Into<BoxError>>(error: ReadError<E>) -> StatusCode {
    let ReadError::Body(error) = error else {
        return StatusCode::PAYLOAD_TOO_LARGE;
    };
    let error: BoxError = error.into();
    if error_chain(&*error).any(is_timeout) {
        return StatusCode::REQUEST_TIMEOUT;
    }
    StatusCode::BAD_REQUEST
}

fn is_json_request(parts: &Parts) -> bool {
    parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(header_text)
        .is_some_and(content_type::is_json)
}

impl<A: MessageAdmitter, N: SetOnceNonceStore> Handler<A, N> {
    pub fn builder(admitter: A, nonce_store: N) -> HandlerBuilder<A, N> {
        HandlerBuilder {
            admitter,
            nonce_store,
            token: String::new(),
            metrics: Box::new(NoopMetrics),
            admit_timeout: Some(DEFAULT_ADMIT_TIMEOUT),
            nonce_timeout: Some(DEFAULT_NONCE_TIMEOUT),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        }
    }

    pub fn signature_version_diagnostics(&self) -> SignatureVersionDiagnostics {
        self.diagnostics.snapshot()
    }

    pub async fn close(&self) {
        self.lifecycle.close().await;
    }

    pub async fn close_within(&self, grace: Duration) -> Result<(), Error> {
        if self.lifecycle.close_within(grace).await {
            return Ok(());
        }
        Err(Error::message(
            "close webhook handler: in-flight admissions did not drain within the grace period",
        ))
    }

    pub async fn handle<B>(&self, request: Request<B>) -> StatusCode
    where
        B: Body,
        B::Error: Into<BoxError>,
    {
        self.metrics.observe_request();
        let (parts, body) = request.into_parts();
        let (body, message_id, slot) = match self.accept_transport(&parts, body).await {
            Ok(accepted) => accepted,
            Err(status) => return status,
        };
        let request = match self.decode(&body) {
            Ok(request) => request,
            Err(status) => return status,
        };
        if message_id != request.message_id {
            self.metrics.observe_bad_request();
            return StatusCode::BAD_REQUEST;
        }
        let message = build_message(request);
        let started = Instant::now();
        let admission = self.admit(&message, &body, slot).await;
        self.metrics.observe_handler_duration(started.elapsed());
        self.admission_status(admission)
    }

    async fn accept_transport<'p, B>(
        &self,
        parts: &'p Parts,
        body: B,
    ) -> Result<(Bytes, &'p str, Slot<'_>), StatusCode>
    where
        B: Body,
        B::Error: Into<BoxError>,
    {
        if parts.method != Method::POST {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        self.authorize(parts, body).await
    }

    async fn authorize<'p, B>(
        &self,
        parts: &'p Parts,
        body: B,
    ) -> Result<(Bytes, &'p str, Slot<'_>), StatusCode>
    where
        B: Body,
        B::Error: Into<BoxError>,
    {
        if let Some(signed) = self.authorize_headers(parts) {
            if !is_json_request(parts) {
                return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
            }
            let body = self.read_body(body).await?;
            match self.authorize_body(parts, &signed, &body).await {
                Outcome::Accept(slot) => return Ok((body, signed.message_id, slot)),
                Outcome::Unavailable => return Err(StatusCode::SERVICE_UNAVAILABLE),
                Outcome::Closed => {
                    self.metrics.observe_enqueue_failure();
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                Outcome::Reject => {}
            }
        }
        self.metrics.observe_unauthorized();
        Err(StatusCode::UNAUTHORIZED)
    }

    fn count_version(&self, headers: &http::HeaderMap) -> bool {
        let counter = match signature_version(headers) {
            SignatureVersion::Accepted => return true,
            SignatureVersion::Unknown => &self.diagnostics.unknown_rejected,
            SignatureVersion::Malformed => &self.diagnostics.malformed_rejected,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        false
    }

    fn authorize_headers<'p>(&self, parts: &'p Parts) -> Option<SignedHeaders<'p>> {
        if !has_signature_headers(&parts.headers) || !self.count_version(&parts.headers) {
            return None;
        }
        let headers = &parts.headers;
        let signed = SignedHeaders {
            timestamp: unique_value(headers, &IRIS_TIMESTAMP),
            nonce: unique_value(headers, &IRIS_NONCE),
            signature: unique_value(headers, &IRIS_SIGNATURE),
            body_sha256: unique_value(headers, &IRIS_BODY_SHA256),
            target: canonical_target(request_target(&parts.uri)).ok()?,
            message_id: message_id_header(headers)?,
        };
        let complete = [
            signed.timestamp,
            signed.nonce,
            signed.signature,
            signed.body_sha256,
        ]
        .into_iter()
        .all(|value| !value.is_empty());
        let fresh =
            timestamp_within_replay_window(signed.timestamp, self.replay_window, SystemTime::now());
        if !complete || !fresh {
            return None;
        }
        let transcript = WebhookTranscript {
            authority: request_authority(&parts.uri, headers)?,
            method: parts.method.as_str(),
            target: &signed.target,
            timestamp: signed.timestamp,
            nonce: signed.nonce,
            message_id: signed.message_id,
            body_sha256: signed.body_sha256,
        };
        let expected = transcript.sign(&self.signer).ok()?;
        verify_slices_are_equal(signed.signature.as_bytes(), expected.as_bytes()).ok()?;
        Some(signed)
    }

    async fn read_body<B>(&self, body: B) -> Result<Bytes, StatusCode>
    where
        B: Body,
        B::Error: Into<BoxError>,
    {
        httputil::read_limited(body, self.max_body_bytes)
            .await
            .map_err(|error| {
                self.metrics.observe_bad_request();
                status_for_body_error(error)
            })
    }

    async fn authorize_body(
        &self,
        parts: &Parts,
        signed: &SignedHeaders<'_>,
        body: &[u8],
    ) -> Outcome<'_> {
        let body_sha256 = sha256_hex(body);
        if verify_slices_are_equal(signed.body_sha256.as_bytes(), body_sha256.as_bytes()).is_err() {
            return Outcome::Reject;
        }
        self.diagnostics
            .v3_validated
            .fetch_add(1, Ordering::Relaxed);
        let Some(slot) = self.lifecycle.enter() else {
            return Outcome::Closed;
        };
        match self.check_nonce(parts.method.as_str(), signed).await {
            NonceOutcome::Accept => Outcome::Accept(slot),
            NonceOutcome::Reject => Outcome::Reject,
            NonceOutcome::Unavailable => Outcome::Unavailable,
            NonceOutcome::Closed => Outcome::Closed,
        }
    }

    async fn check_nonce(&self, method: &str, signed: &SignedHeaders<'_>) -> NonceOutcome {
        let parts = [signed.target.as_str(), signed.timestamp, signed.nonce];
        let mut key = String::with_capacity(
            method.len() + parts.iter().map(|part| part.len() + 1).sum::<usize>(),
        );
        key.push_str(method);
        key.make_ascii_uppercase();
        for part in parts {
            key.push('\n');
            key.push_str(part);
        }
        let check = async {
            let call = self.nonce_store.is_duplicate(&key, self.replay_window * 2);
            match self.nonce_timeout {
                Some(timeout) => tokio::time::timeout(timeout, call).await,
                None => Ok(call.await),
            }
        };
        let outcome = tokio::select! {
            () = self.lifecycle.cancelled() => return NonceOutcome::Closed,
            outcome = check => outcome,
        };
        let error = match outcome {
            Ok(Ok(false)) => return NonceOutcome::Accept,
            Ok(Ok(true)) => return NonceOutcome::Reject,
            Ok(Err(error)) => format!("check nonce replay: {}", chain_text(&*error)),
            Err(_) => "check nonce replay: deadline exceeded".to_owned(),
        };
        tracing::warn!(
            error,
            "webhook hmac nonce check failed; the request is rejected with 503 so the sender retransmits instead of dropping it"
        );
        NonceOutcome::Unavailable
    }

    fn decode(&self, body: &[u8]) -> Result<WebhookRequest, StatusCode> {
        let started = Instant::now();
        let result = parse_request(body);
        self.metrics.observe_decode_latency(started.elapsed());
        result.map_err(|failure| {
            if matches!(failure, ParseFailure::Decode(_)) {
                tracing::warn!(error = chain_text(&failure), "webhook decode failed");
            }
            self.metrics.observe_bad_request();
            StatusCode::BAD_REQUEST
        })
    }

    async fn admit(&self, message: &Message, body: &Bytes, _slot: Slot<'_>) -> Option<Admission> {
        let admission = async {
            match self.admit_timeout {
                Some(timeout) => {
                    tokio::time::timeout(timeout, self.admitter.admit_message(message, body)).await
                }
                None => Ok(self.admitter.admit_message(message, body).await),
            }
        };
        tokio::select! {
            () = self.lifecycle.cancelled() => None,
            result = admission => self.admitted(result),
        }
    }

    fn admitted(
        &self,
        result: Result<Result<Admission, BoxError>, tokio::time::error::Elapsed>,
    ) -> Option<Admission> {
        match result {
            Ok(Ok(admission)) => Some(admission),
            Ok(Err(error)) => {
                tracing::warn!(error = chain_text(&*error), "webhook admission failed");
                None
            }
            Err(_) => {
                tracing::warn!(timeout = ?self.admit_timeout, "webhook admission timed out");
                None
            }
        }
    }

    fn admission_status(&self, admission: Option<Admission>) -> StatusCode {
        match admission {
            Some(Admission::Accepted) => {
                self.metrics.observe_accepted();
                StatusCode::OK
            }
            Some(Admission::AlreadyAdmitted) => {
                self.metrics.observe_duplicate();
                StatusCode::OK
            }
            None => {
                self.metrics.observe_enqueue_failure();
                StatusCode::SERVICE_UNAVAILABLE
            }
        }
    }
}
