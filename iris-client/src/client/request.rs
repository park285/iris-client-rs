use std::borrow::Cow;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderValue, Method};
use serde::Serialize;
use tokio::time::Instant;

use super::{Inner, PATH_HEALTH, PATH_READY, PATH_REPLY};
use crate::error::{Error, ErrorKind, redacted_url};
use crate::hmac::{
    EMPTY_BODY_SHA256_HEX, IRIS_BODY_SHA256, IRIS_NONCE, IRIS_SIGNATURE, IRIS_TIMESTAMP,
    Transcript, push_hex, sha256_hex,
};
use crate::multipart::Envelope;
use crate::request_target::{TargetError, canonical_request_target};
use crate::transport::{Chunks, Outgoing};

struct PostBody {
    chunks: Chunks,
    sha256: String,
    content_type: Cow<'static, str>,
    idempotent: bool,
}

pub(super) struct Call<'a> {
    pub(super) path: &'a str,
    post: Option<PostBody>,
}

impl<'a> Call<'a> {
    pub(super) const fn get(path: &'a str) -> Self {
        Self { path, post: None }
    }

    pub(super) fn json(
        path: &'a str,
        body: &impl Serialize,
        idempotent: bool,
    ) -> Result<Self, Error> {
        let payload = serde_json::to_vec(body)
            .map_err(|error| Error::caused(format!("post {path}: encode request body"), error))?;
        Ok(Self {
            path,
            post: Some(PostBody {
                sha256: sha256_hex(&payload),
                chunks: Chunks::Single(Some(Bytes::from(payload))),
                content_type: Cow::Borrowed("application/json"),
                idempotent,
            }),
        })
    }

    pub(super) fn upload(envelope: Envelope, has_key: bool) -> Self {
        Self {
            path: PATH_REPLY,
            post: Some(PostBody {
                chunks: Chunks::multipart(envelope.chunks),
                sha256: envelope.body_sha256,
                content_type: Cow::Owned(envelope.content_type),
                idempotent: has_key,
            }),
        }
    }

    pub(super) const fn is_post(&self) -> bool {
        self.post.is_some()
    }

    pub(super) const fn op(&self) -> &'static str {
        if self.is_post() { "post" } else { "get" }
    }

    pub(super) fn idempotent(&self) -> bool {
        self.post.as_ref().is_none_or(|body| body.idempotent)
    }
}

pub(super) struct Signed<'a> {
    pub(super) call: &'a Call<'a>,
    pub(super) deadline: Instant,
    pub(super) request: Outgoing<'a>,
    pub(super) epoch: Arc<str>,
}

fn target_error(error: TargetError) -> Error {
    const PREFIX: &str = "sign iris request";
    match error {
        TargetError::DuplicateQueryKey => {
            Error::from_kind(ErrorKind::DuplicateQueryKey).context(PREFIX)
        }
        TargetError::MalformedQuery => Error::caused(PREFIX, error),
    }
}

fn nonce(epoch: &str) -> Result<String, Error> {
    let mut random = [0_u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::message("iris: secure random source failed"))?;
    let mut value = String::with_capacity(epoch.len() + 1 + 2 * random.len());
    value.push_str(epoch);
    value.push('.');
    push_hex(&mut value, &random);
    Ok(value)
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
        self.check_open()?;
        let probe = *method == Method::GET && (path == PATH_HEALTH || path == PATH_READY);
        if !self.http1_probe_only || probe {
            return Ok(());
        }
        let message = format!("{method} {}", redacted_url(path));
        Err(Error::not_sent(
            message,
            Some(Error::from_kind(ErrorKind::Http1ProbeOnly)),
        ))
    }

    pub(super) async fn sign<'a>(
        &self,
        call: &'a Call<'_>,
        deadline: Instant,
    ) -> Result<Signed<'a>, Error> {
        let method = if call.is_post() {
            Method::POST
        } else {
            Method::GET
        };
        self.check_probe_route(&method, call.path)?;
        let epoch = self.auth_epoch(deadline).await?;
        let target = canonical_request_target(call.path).map_err(target_error)?;
        let timestamp = now_millis()?.to_string();
        let nonce = nonce(&epoch)?;
        let body_sha256 = call
            .post
            .as_ref()
            .map_or(EMPTY_BODY_SHA256_HEX, |body| body.sha256.as_str());
        let signature = Transcript {
            method: method.as_str(),
            target: &target,
            timestamp: &timestamp,
            nonce: &nonce,
            body_sha256,
        }
        .sign(&self.signer);
        let mut headers = HeaderMap::with_capacity(5);
        headers.insert(IRIS_TIMESTAMP, header(&timestamp)?);
        headers.insert(IRIS_NONCE, header(&nonce)?);
        headers.insert(IRIS_SIGNATURE, header(&signature)?);
        headers.insert(IRIS_BODY_SHA256, header(body_sha256)?);
        let body = if let Some(post) = &call.post {
            headers.insert(CONTENT_TYPE, header(&post.content_type)?);
            post.chunks.clone()
        } else {
            Chunks::Single(None)
        };
        Ok(Signed {
            call,
            deadline,
            request: Outgoing {
                method,
                target: call.path,
                headers,
                body,
            },
            epoch,
        })
    }
}
