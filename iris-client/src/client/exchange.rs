#[cfg(test)]
mod tests;

use std::fmt::Write;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http::header::{LOCATION, RETRY_AFTER};
use http::uri::Authority;
use http::{HeaderMap, Uri};
use httputil::ReadError;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::time::Instant;

use super::Inner;
use super::request::{Call, Signed};
use super::retry_after::parse_retry_after;
use crate::endpoint::BaseEndpoint;
use crate::error::{
    AUTH_EPOCH_MISMATCH_CODE, Error, ErrorKind, HttpError, TransportError, redacted_url,
};
use crate::json::{self, ValueScanner, is_space};
use crate::transport::{Body, Incoming, Outgoing, bounded};

pub const TYPED_RESPONSE_MAX_BYTES: usize = 16 << 20;
const RESPONSE_READ_AHEAD_BYTES: usize = 1 << 20;
const TRAILER_MAX_BYTES: usize = 512;
const SUCCESS_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
const ERROR_BODY_PARSE_MAX: usize = 64 << 10;
const ERROR_BODY_MAX: usize = 512;
const ERROR_CODE_MAX: usize = 128;
const REDIRECT_STATUSES: [u16; 5] = [301, 302, 303, 307, 308];

pub fn retry_after_of(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_retry_after(value, SystemTime::now()))
}

const fn too_large(limit: usize) -> ErrorKind {
    ErrorKind::ResponseTooLarge { limit: Some(limit) }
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

impl Inner {
    async fn dispatch(
        &self,
        outgoing: Outgoing<'_>,
        call: &Call<'_>,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        self.check_open()?;
        let failure = |cause| {
            let url = (!call.is_post()).then(|| format!("{}{}", self.base.as_str(), call.path));
            Error::transport(TransportError::new(
                call.op(),
                url.as_deref().unwrap_or(call.path),
                call.idempotent(),
                Some(cause),
            ))
        };
        let incoming = self
            .transport
            .send(&self.base, outgoing, deadline)
            .await
            .map_err(failure)?;
        match redirect_refusal(&self.base, &incoming) {
            Some(refusal) => Err(failure(refusal)),
            None => Ok(incoming),
        }
    }

    async fn exchange(&self, call: &Call<'_>, deadline: Instant) -> Result<Incoming, Error> {
        let signed = self
            .sign(call, deadline)
            .await
            .map_err(|error| error.context(format!("{} {}", call.op(), redacted_url(call.path))))?;
        self.execute(signed).await
    }

    pub(super) async fn execute(&self, mut signed: Signed<'_>) -> Result<Incoming, Error> {
        let mut refreshed = false;
        loop {
            let call = signed.call;
            let deadline = signed.deadline;
            let incoming = self.dispatch(signed.request, call, deadline).await?;
            if (200..300).contains(&incoming.status) {
                return Ok(incoming);
            }
            let failure = read_error_response(call.path, incoming, deadline).await;
            let mismatch = failure.is_epoch_mismatch();
            if mismatch {
                self.epoch.forget(&signed.epoch);
            }
            if !mismatch || refreshed {
                return Err(response_failure(call, failure));
            }
            refreshed = true;
            signed = self.sign(call, deadline).await?;
        }
    }

    async fn decode_typed<T: DeserializeOwned>(
        &self,
        incoming: Incoming,
        call: &Call<'_>,
        deadline: Instant,
    ) -> Result<T, Error> {
        let mut body = incoming.body;
        let first =
            read_first_value(&mut body, deadline)
                .await
                .map_err(|failure| match failure {
                    ReadError::TooLarge { .. } => decode_failure(
                        call,
                        Error::from_kind(too_large(TYPED_RESPONSE_MAX_BYTES)),
                        false,
                    ),
                    ReadError::Body(error) => decode_failure(call, error, true),
                })?;
        let (value, trailer) = first.decode(call)?;
        let drain_deadline = deadline.min(Instant::now() + SUCCESS_DRAIN_TIMEOUT.min(self.timeout));
        drain(&mut body, trailer, drain_deadline, deadline)
            .await
            .map_err(|error| trailer_failure(call, error))?;
        Ok(value)
    }

    pub(super) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        self.check_open()?;
        self.request_typed(&Call::get(path)).await
    }

    pub(super) async fn request_typed<T: DeserializeOwned>(
        &self,
        call: &Call<'_>,
    ) -> Result<T, Error> {
        let deadline = Instant::now() + self.timeout;
        let incoming = self.exchange(call, deadline).await?;
        self.decode_typed(incoming, call, deadline).await
    }

    pub(super) async fn request_media(
        &self,
        call: &Call<'_>,
        limit: usize,
    ) -> Result<crate::types::MediaChunkResponse, Error> {
        let deadline = Instant::now() + self.timeout;
        let mut incoming = self.exchange(call, deadline).await?;
        if incoming.status != 200 {
            return Err(Error::invalid_input("expected a 200 media response"));
        }
        let context = || format!("decode {} response", redacted_url(call.path));
        let payload = read_capped(&mut incoming.body, deadline, limit)
            .await
            .map_err(|error| match error {
                ReadError::TooLarge { .. } => Error::from_kind(too_large(limit)).context(context()),
                ReadError::Body(error) => {
                    unknown_outcome(call, error.context("read body").context(context()))
                }
            })?;
        crate::media::decode_response(&incoming.headers, payload)
            .map_err(|error| error.context(context()))
    }
}

fn response_failure(call: &Call<'_>, failure: HttpError) -> Error {
    Error::http(failure).context(format!("{} {}", call.op(), redacted_url(call.path)))
}

fn decode_failure(call: &Call<'_>, error: Error, interrupted: bool) -> Error {
    let error = error.context(format!("decode {} response", redacted_url(call.path)));
    if call.is_post() || interrupted {
        return unknown_outcome(call, error);
    }
    error
}

fn unknown_outcome(call: &Call<'_>, cause: Error) -> Error {
    Error::transport(TransportError::new(
        call.op(),
        call.path,
        call.idempotent(),
        Some(cause),
    ))
}

fn trailer_failure(call: &Call<'_>, error: Error) -> Error {
    unknown_outcome(call, error.context("decode response trailer"))
}

struct FirstValue {
    value: Bytes,
    trailing: Bytes,
}

impl FirstValue {
    fn decode<T: DeserializeOwned>(self, call: &Call<'_>) -> Result<(T, Trailer), Error> {
        let value =
            json::decode(&self.value).map_err(|error| decode_failure(call, error, false))?;
        let mut trailer = Trailer {
            seen: 0,
            total: self.value.len(),
        };
        trailer
            .push(&self.trailing)
            .map_err(|error| trailer_failure(call, error))?;
        Ok((value, trailer))
    }
}

#[derive(Default)]
struct ResponseBuffer {
    scanner: ValueScanner,
    partial: Vec<u8>,
}

impl ResponseBuffer {
    fn push(
        &mut self,
        mut chunk: Bytes,
        hint: usize,
    ) -> Result<Option<FirstValue>, ReadError<Error>> {
        let previous = self.partial.len();
        let remaining = TYPED_RESPONSE_MAX_BYTES - previous;
        chunk.truncate(remaining + 1);
        let end = self.scanner.feed(&chunk);
        if end.unwrap_or(previous + chunk.len()) > TYPED_RESPONSE_MAX_BYTES {
            return Err(ReadError::TooLarge {
                limit: TYPED_RESPONSE_MAX_BYTES as u64,
            });
        }
        if let Some(end) = end {
            let trailing = chunk.split_off(end - previous);
            let value = if previous == 0 {
                chunk
            } else {
                self.partial.extend_from_slice(&chunk);
                Bytes::from(std::mem::take(&mut self.partial))
            };
            return Ok(Some(FirstValue { value, trailing }));
        }
        if previous == 0 && !chunk.is_empty() {
            self.partial
                .reserve(hint.min(RESPONSE_READ_AHEAD_BYTES).max(chunk.len()));
        }
        self.partial.extend_from_slice(&chunk);
        Ok(None)
    }
}

async fn read_first_value(
    body: &mut Body,
    deadline: Instant,
) -> Result<FirstValue, ReadError<Error>> {
    let hint = usize::try_from(http_body::Body::size_hint(body).lower())
        .unwrap_or(TYPED_RESPONSE_MAX_BYTES);
    let mut buffer = ResponseBuffer::default();
    while let Some(chunk) = bounded(deadline, body.next())
        .await
        .map_err(ReadError::Body)?
    {
        if let Some(first) = buffer.push(chunk, hint)? {
            return Ok(first);
        }
    }
    Ok(FirstValue {
        value: Bytes::from(buffer.partial),
        trailing: Bytes::new(),
    })
}

#[derive(Clone, Copy)]
struct Trailer {
    seen: usize,
    total: usize,
}

impl Trailer {
    fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        self.seen += chunk.len();
        self.total += chunk.len();
        self.check(chunk)
    }

    fn check(self, latest: &[u8]) -> Result<(), Error> {
        if !latest.iter().all(|byte| is_space(*byte)) {
            return Err(Error::from_kind(ErrorKind::UnexpectedResponseBytes));
        }
        if self.seen > TRAILER_MAX_BYTES {
            return Err(Error::from_kind(too_large(TRAILER_MAX_BYTES)));
        }
        if self.total > TYPED_RESPONSE_MAX_BYTES {
            return Err(Error::from_kind(too_large(TYPED_RESPONSE_MAX_BYTES)));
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
                let cause = Error::from_kind(ErrorKind::DeadlineExceeded);
                return Err(cause.context("drain response trailer"));
            }
            Err(_) => return Err(Error::from_kind(ErrorKind::ResponseDrainTimeout)),
        };
        trailer.push(&chunk)?;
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
        .unwrap_or_else(|_| {
            Err(ReadError::Body(Error::from_kind(
                ErrorKind::DeadlineExceeded,
            )))
        })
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
    crate::redact::redact_cow(&String::from_utf8_lossy(kept))
        .trim()
        .to_owned()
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

impl ErrorBody {
    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Complete(bytes) | Self::Partial(bytes) => bytes,
        }
    }
}

pub(super) async fn read_error_body_capped(
    body: &mut Body,
    deadline: Instant,
    limit: usize,
) -> ErrorBody {
    let mut payload = Vec::new();
    while payload.len() <= limit {
        match bounded(deadline, body.next()).await {
            Ok(Some(chunk)) => append_capped(&mut payload, &chunk, limit),
            Ok(None) => return ErrorBody::Complete(payload),
            Err(_) => break,
        }
    }
    payload.truncate(limit + 1);
    ErrorBody::Partial(payload)
}

pub async fn read_error_response(
    path: &str,
    mut incoming: Incoming,
    deadline: Instant,
) -> HttpError {
    let retry_after = retry_after_of(&incoming.headers);
    let (payload, code) =
        match read_error_body_capped(&mut incoming.body, deadline, ERROR_BODY_PARSE_MAX).await {
            ErrorBody::Complete(payload) => {
                let code = parse_http_error_code(&payload);
                (payload, code)
            }
            ErrorBody::Partial(payload) => (payload, None),
        };
    HttpError::new(incoming.status, path, &truncate_error_body(&payload))
        .with_retry_after(retry_after)
        .with_code(code)
}
