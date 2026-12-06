#[cfg(test)]
mod tests;

use std::fmt::Write;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use bytes::Bytes;
use http::header::{CONTENT_TYPE, LOCATION, RETRY_AFTER};
use http::uri::Authority;
use http::{HeaderMap, HeaderValue, Method, Uri};
use httputil::ReadError;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;

use super::retry_after::parse_retry_after;
use super::{Inner, PATH_HEALTH, PATH_READY};
use crate::endpoint::BaseEndpoint;
use crate::error::{
    AUTH_EPOCH_MISMATCH_CODE, Error, HttpError, Sentinel, TransportError, redacted_url,
};
use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_NONCE, IRIS_SIGNATURE, IRIS_TIMESTAMP, TargetError, Transcript,
    canonical_request_target, hex,
};
use crate::json::{self, ValueScanner, is_space};
use crate::redact::redact;
use crate::transport::{Body, Incoming, Outgoing};

pub const TYPED_RESPONSE_MAX_BYTES: usize = 16 << 20;
pub const STRICT_RESPONSE_MAX_BYTES: usize = 1 << 20;
const TRAILER_MAX_BYTES: usize = 512;
const SUCCESS_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
const ERROR_BODY_PARSE_MAX: usize = 64 << 10;
const ERROR_BODY_MAX: usize = 512;
const ERROR_CODE_MAX: usize = 128;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

pub struct Prepared {
    pub method: Method,
    pub path: String,
    pub body: Vec<Bytes>,
    pub body_sha256: String,
    pub content_type: Option<String>,
}

pub struct Call<'a> {
    pub prepared: &'a Prepared,
    pub op: &'a str,
    pub path: &'a str,
    pub url: &'a str,
    pub idempotent: bool,
}

pub struct Attempt {
    pub deadline: Instant,
    pub refreshed: bool,
}

pub async fn bounded<T>(
    deadline: Instant,
    future: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout_at(deadline, future)
        .await
        .unwrap_or_else(|_| Err(Error::sentinel(Sentinel::DeadlineExceeded)))
}

pub fn retry_after_of(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_retry_after(value, SystemTime::now()))
}

fn too_large(limit: usize) -> Error {
    let sentinel = Error::sentinel(Sentinel::ResponseTooLarge);
    Error::wrap(format!("{sentinel} (limit {limit} bytes)"), vec![sentinel])
}

fn origin(scheme: &str, authority: &str) -> String {
    format!("{scheme}://{authority}")
}

fn host_port(authority: &Authority) -> &str {
    let text = authority.as_str();
    text.rsplit_once('@').map_or(text, |(_, host)| host)
}

fn location_origin(base_scheme: &str, location: &[u8]) -> Option<String> {
    let mut text = String::with_capacity(location.len());
    if location.starts_with(b"//") {
        text.push_str(base_scheme);
        text.push(':');
    }
    for &byte in location {
        if byte.is_ascii_graphic() {
            text.push(char::from(byte));
        } else {
            let _ = write!(text, "%{byte:02X}");
        }
    }
    let uri = text.parse::<Uri>().ok()?;
    Some(origin(uri.scheme_str()?, host_port(uri.authority()?)))
}

pub fn redirect_refusal(base: &BaseEndpoint, incoming: &Incoming) -> Option<Error> {
    if !REDIRECT_STATUSES.contains(&incoming.status) {
        return None;
    }
    let location = incoming.headers.get(LOCATION)?.as_bytes();
    if location.is_empty() {
        return None;
    }
    let from = origin(base.scheme(), base.host());
    let to = location_origin(base.scheme(), location).unwrap_or_else(|| from.clone());
    Some(Error::message(format!(
        "iris: refusing redirect of signed request from {from:?} to {to:?}"
    )))
}

fn target_error(error: TargetError) -> Error {
    const PREFIX: &str = "sign iris request: sign request: canonical target";
    match error {
        TargetError::DuplicateQueryKey => {
            let marker = Error::sentinel(Sentinel::DuplicateQueryKey);
            Error::wrap(format!("{PREFIX}: {marker}"), vec![marker])
        }
        TargetError::MalformedQuery => Error::caused(PREFIX, error),
    }
}

fn nonce(epoch: &str) -> Result<String, Error> {
    let mut random = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("iris: secure random source failed"))?;
    Ok(format!("{epoch}.{}", hex(&random)))
}

fn now_millis() -> Result<u128, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .map_err(|_| Error::message("iris: system clock is before the Unix epoch"))
}

fn header(value: &str) -> Result<HeaderValue, Error> {
    HeaderValue::from_str(value).map_err(|error| Error::caused("build iris request", error))
}

impl Inner {
    pub(crate) fn check_probe_route(&self, method: &Method, path: &str) -> Result<(), Error> {
        let probe = *method == Method::GET && (path == PATH_HEALTH || path == PATH_READY);
        if !self.http1_probe_only || probe {
            return Ok(());
        }
        let message = format!(
            "{method} {}: {}",
            redacted_url(path),
            Sentinel::Http1ProbeOnly.text()
        );
        Err(Error::not_sent(
            &message,
            vec![Error::sentinel(Sentinel::Http1ProbeOnly)],
        ))
    }

    pub(crate) async fn sign(
        &self,
        prepared: &Prepared,
        deadline: Instant,
    ) -> Result<Outgoing, Error> {
        self.check_probe_route(&prepared.method, &prepared.path)?;
        let epoch = self.auth_epoch(deadline).await?;
        let target = canonical_request_target(&prepared.path).map_err(target_error)?;
        let timestamp = now_millis()?.to_string();
        let nonce = nonce(&epoch)?;
        let signature = Transcript {
            method: prepared.method.as_str(),
            target: &target,
            timestamp: &timestamp,
            nonce: &nonce,
            body_sha256: &prepared.body_sha256,
        }
        .sign(&self.signer);
        let mut headers = HeaderMap::new();
        headers.insert(IRIS_TIMESTAMP, header(&timestamp)?);
        headers.insert(IRIS_NONCE, header(&nonce)?);
        headers.insert(IRIS_SIGNATURE, header(&signature)?);
        headers.insert(IRIS_BODY_SHA256, header(&prepared.body_sha256)?);
        if let Some(content_type) = &prepared.content_type {
            headers.insert(CONTENT_TYPE, header(content_type)?);
        }
        Ok(Outgoing {
            method: prepared.method.clone(),
            target: prepared.path.clone(),
            headers,
            body: prepared.body.clone(),
        })
    }

    async fn dispatch(
        &self,
        outgoing: &Outgoing,
        call: &Call<'_>,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        let failure = |cause| {
            Error::transport(TransportError {
                op: call.op.to_owned(),
                url: call.url.to_owned(),
                idempotent: call.idempotent,
                cause: Some(cause),
            })
        };
        let incoming = bounded(deadline, self.transport.send(&self.base, outgoing))
            .await
            .map_err(failure)?;
        match redirect_refusal(&self.base, &incoming) {
            Some(refusal) => Err(failure(refusal)),
            None => Ok(incoming),
        }
    }

    pub(crate) async fn execute(
        &self,
        mut outgoing: Outgoing,
        call: &Call<'_>,
        attempt: &mut Attempt,
    ) -> Result<Incoming, Error> {
        loop {
            let incoming = self.dispatch(&outgoing, call, attempt.deadline).await?;
            if (200..300).contains(&incoming.status) {
                return Ok(incoming);
            }
            let failure = read_error_response(call.path, incoming, attempt.deadline).await;
            let nonce = outgoing
                .headers
                .get(IRIS_NONCE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            if !self.should_refresh(nonce, &failure, &mut attempt.refreshed) {
                return Err(response_failure(call, failure));
            }
            outgoing = self.sign(call.prepared, attempt.deadline).await?;
        }
    }

    pub(crate) async fn decode_typed<T: DeserializeOwned>(
        &self,
        incoming: Incoming,
        call: &Call<'_>,
        deadline: Instant,
    ) -> Result<T, Error> {
        let mut body = incoming.body;
        let read = read_first_value(&mut body, deadline).await;
        let value = decode_first_value(&read)
            .map_err(|error| decode_failure(call, error, read.failure.is_some()))?;
        let drain_deadline = deadline.min(Instant::now() + SUCCESS_DRAIN_TIMEOUT.min(self.timeout));
        let trailer = Trailer {
            seen: read.buffer.len() - read.end.unwrap_or(read.buffer.len()),
            total: read.buffer.len(),
        };
        trailer
            .check(&read.buffer[read.buffer.len() - trailer.seen..])
            .map_err(|error| trailer_failure(call, error))?;
        drain(&mut body, trailer, drain_deadline, deadline)
            .await
            .map_err(|error| trailer_failure(call, error))?;
        Ok(value)
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let deadline = Instant::now() + self.timeout;
        let prepared = Prepared {
            method: Method::GET,
            path: path.to_owned(),
            body: Vec::new(),
            body_sha256: crate::hmac::EMPTY_BODY_SHA256_HEX.to_owned(),
            content_type: None,
        };
        let outgoing = self
            .sign(&prepared, deadline)
            .await
            .map_err(|error| error.context(&format!("get {}", redacted_url(path))))?;
        let url = redacted_url(&format!("{}{path}", self.base.as_str()));
        let call = Call {
            prepared: &prepared,
            op: "get",
            path,
            url: &url,
            idempotent: true,
        };
        let mut attempt = Attempt {
            deadline,
            refreshed: false,
        };
        let incoming = self.execute(outgoing, &call, &mut attempt).await?;
        self.decode_typed(incoming, &call, deadline).await
    }

    pub(crate) async fn post_reply<T: DeserializeOwned>(
        &self,
        prepared: &Prepared,
        has_key: bool,
    ) -> Result<T, Error> {
        let deadline = Instant::now() + self.timeout;
        let outgoing = self
            .sign(prepared, deadline)
            .await
            .map_err(|error| error.context(&format!("post {}", prepared.path)))?;
        let call = Call {
            prepared,
            op: "post",
            path: &prepared.path,
            url: &prepared.path,
            idempotent: has_key,
        };
        let mut attempt = Attempt {
            deadline,
            refreshed: false,
        };
        let incoming = self.execute(outgoing, &call, &mut attempt).await?;
        self.decode_typed(incoming, &call, deadline).await
    }

    pub(crate) async fn post_strict<T: DeserializeOwned>(
        &self,
        prepared: &Prepared,
    ) -> Result<T, Error> {
        let deadline = Instant::now() + self.timeout;
        let path = prepared.path.as_str();
        let outgoing = self
            .sign(prepared, deadline)
            .await
            .map_err(|error| error.context(&format!("post {path}")))?;
        let call = Call {
            prepared,
            op: "post",
            path,
            url: path,
            idempotent: true,
        };
        let mut attempt = Attempt {
            deadline,
            refreshed: false,
        };
        let mut incoming = self.execute(outgoing, &call, &mut attempt).await?;
        let context = format!("decode {path} response");
        let payload = read_capped(&mut incoming.body, deadline, STRICT_RESPONSE_MAX_BYTES)
            .await
            .map_err(|error| match error {
                ReadError::TooLarge { .. } => {
                    too_large(STRICT_RESPONSE_MAX_BYTES).context(&context)
                }
                ReadError::Body(error) => {
                    unknown_outcome(&call, error.context("read body").context(&context))
                }
            })?;
        json::decode(&payload).map_err(|error| Error::caused(context, error))
    }
}

fn response_failure(call: &Call<'_>, failure: HttpError) -> Error {
    Error::http(failure).context(&format!("{} {}", call.op, redacted_url(call.path)))
}

fn decode_failure(call: &Call<'_>, error: Error, interrupted: bool) -> Error {
    let error = error.context(&format!("decode {} response", redacted_url(call.path)));
    if call.op == "post" || interrupted {
        return unknown_outcome(call, error);
    }
    error
}

fn unknown_outcome(call: &Call<'_>, cause: Error) -> Error {
    Error::transport(TransportError {
        op: call.op.to_owned(),
        url: call.path.to_owned(),
        idempotent: call.idempotent,
        cause: Some(cause),
    })
}

fn trailer_failure(call: &Call<'_>, error: Error) -> Error {
    unknown_outcome(call, error.context("decode response trailer"))
}

struct FirstValue {
    buffer: Vec<u8>,
    end: Option<usize>,
    failure: Option<Error>,
}

async fn read_first_value(body: &mut Body, deadline: Instant) -> FirstValue {
    let mut scanner = ValueScanner::default();
    let mut buffer = Vec::new();
    loop {
        if let Some(end) = scanner.feed(&buffer) {
            return FirstValue {
                buffer,
                end: Some(end),
                failure: None,
            };
        }
        if buffer.len() > TYPED_RESPONSE_MAX_BYTES {
            return FirstValue {
                buffer,
                end: None,
                failure: None,
            };
        }
        match bounded(deadline, body.next()).await {
            Ok(Some(chunk)) => append_capped(&mut buffer, &chunk, TYPED_RESPONSE_MAX_BYTES),
            Ok(None) => {
                return FirstValue {
                    buffer,
                    end: None,
                    failure: None,
                };
            }
            Err(error) => {
                return FirstValue {
                    buffer,
                    end: None,
                    failure: Some(error),
                };
            }
        }
    }
}

fn decode_first_value<T: DeserializeOwned>(read: &FirstValue) -> Result<T, Error> {
    if let Some(error) = &read.failure {
        return Err(error.clone());
    }
    if read.buffer.len() > TYPED_RESPONSE_MAX_BYTES {
        return Err(too_large(TYPED_RESPONSE_MAX_BYTES));
    }
    let value = &read.buffer[..read.end.unwrap_or(read.buffer.len())];
    json::decode(value).map_err(Error::foreign)
}

#[derive(Clone, Copy)]
struct Trailer {
    seen: usize,
    total: usize,
}

impl Trailer {
    fn check(self, latest: &[u8]) -> Result<(), Error> {
        if self.seen > TRAILER_MAX_BYTES {
            return Err(too_large(TRAILER_MAX_BYTES));
        }
        if self.total > TYPED_RESPONSE_MAX_BYTES {
            return Err(too_large(TYPED_RESPONSE_MAX_BYTES));
        }
        if !latest.iter().all(|byte| is_space(*byte)) {
            return Err(Error::sentinel(Sentinel::UnexpectedResponseBytes));
        }
        Ok(())
    }
}

async fn drain(
    body: &mut Body,
    mut trailer: Trailer,
    drain_deadline: Instant,
    deadline: Instant,
) -> Result<(), Error> {
    loop {
        let chunk = match tokio::time::timeout_at(drain_deadline, body.next()).await {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(error)) => return Err(error.context("read response trailer")),
            Err(_) if drain_deadline >= deadline => {
                let cause = Error::sentinel(Sentinel::DeadlineExceeded);
                return Err(cause.context("drain response trailer"));
            }
            Err(_) => return Err(Error::sentinel(Sentinel::ResponseDrainTimeout)),
        };
        trailer.seen += chunk.len();
        trailer.total += chunk.len();
        trailer.check(&chunk)?;
    }
}

pub(super) fn append_capped(payload: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    let room = limit.saturating_add(1).saturating_sub(payload.len());
    payload.extend_from_slice(&chunk[..chunk.len().min(room)]);
}

pub(super) async fn read_capped(
    body: &mut Body,
    deadline: Instant,
    limit: usize,
) -> Result<Bytes, ReadError<Error>> {
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    tokio::time::timeout_at(deadline, httputil::read_limited(body, limit))
        .await
        .unwrap_or_else(|_| Err(ReadError::Body(Error::sentinel(Sentinel::DeadlineExceeded))))
}

#[derive(Deserialize)]
struct CodeDocument {
    #[serde(default, deserialize_with = "json::nullable")]
    code: String,
}

pub fn parse_http_error_code(payload: &[u8]) -> Option<String> {
    let document = json::decode::<CodeDocument>(payload).ok()?;
    let code = document.code.trim();
    if code == AUTH_EPOCH_MISMATCH_CODE && code != document.code {
        return None;
    }
    let valid = !code.is_empty()
        && code.len() <= ERROR_CODE_MAX
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    valid.then(|| code.to_owned())
}

pub fn truncate_error_body(payload: &[u8]) -> String {
    let kept = match payload.get(..ERROR_BODY_MAX) {
        Some(cut) if payload.len() > ERROR_BODY_MAX => whole_characters(cut),
        _ => payload,
    };
    redact(&String::from_utf8_lossy(kept)).trim().to_owned()
}

fn whole_characters(cut: &[u8]) -> &[u8] {
    let last = (cut.len().saturating_sub(3)..cut.len())
        .rfind(|&index| cut[index] & 0xC0 != 0x80)
        .unwrap_or(cut.len());
    match std::str::from_utf8(&cut[last..]) {
        Err(error) if error.error_len().is_none() => &cut[..last + error.valid_up_to()],
        _ => cut,
    }
}

pub enum ErrorBody {
    Complete(Vec<u8>),
    Partial(Vec<u8>),
}

pub async fn read_error_body(body: &mut Body, deadline: Instant) -> ErrorBody {
    let mut payload = Vec::new();
    while payload.len() <= ERROR_BODY_PARSE_MAX {
        match bounded(deadline, body.next()).await {
            Ok(Some(chunk)) => append_capped(&mut payload, &chunk, ERROR_BODY_PARSE_MAX),
            Ok(None) => return ErrorBody::Complete(payload),
            Err(_) => break,
        }
    }
    payload.truncate(ERROR_BODY_PARSE_MAX + 1);
    ErrorBody::Partial(payload)
}

pub async fn read_error_response(
    path: &str,
    mut incoming: Incoming,
    deadline: Instant,
) -> HttpError {
    let retry_after = retry_after_of(&incoming.headers);
    let (payload, code) = match read_error_body(&mut incoming.body, deadline).await {
        ErrorBody::Complete(payload) => {
            let code = parse_http_error_code(&payload);
            (payload, code)
        }
        ErrorBody::Partial(payload) => (payload, None),
    };
    HttpError {
        status: incoming.status,
        url: path.to_owned(),
        retry_after,
        body: truncate_error_body(&payload),
        code,
    }
}
