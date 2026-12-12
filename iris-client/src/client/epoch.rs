use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::{HeaderMap, Method};
use httputil::ReadError;
use serde::Deserialize;
use tokio::time::Instant;

use super::exchange::{
    bounded, read_capped, read_error_body_capped, retry_after_of, truncate_error_body,
};
use super::{Inner, PATH_AUTH_EPOCH};
use crate::error::{AUTH_EPOCH_MISMATCH_CODE, Error, ErrorKind, HttpError, TransportError};
use crate::json;
use crate::transport::Outgoing;

const RESPONSE_MAX_BYTES: usize = 1024;

#[derive(Default)]
pub struct Epoch {
    value: Mutex<Option<Arc<str>>>,
    loading: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct EpochDocument {
    #[serde(default, deserialize_with = "json::nullable")]
    epoch: String,
}

pub fn valid_epoch(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn transport_error(op: &str, cause: Error) -> Error {
    if cause.is_http1_probe_only() {
        return cause;
    }
    let cause = if cause.is_not_sent() {
        cause
    } else {
        Error::not_sent("", Some(cause))
    };
    Error::transport(TransportError::new(op, PATH_AUTH_EPOCH, false, Some(cause)))
}

impl Epoch {
    fn value(&self) -> MutexGuard<'_, Option<Arc<str>>> {
        self.value.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn current(&self) -> Option<Arc<str>> {
        self.value().clone()
    }

    fn store(&self, epoch: &Arc<str>) {
        *self.value() = Some(Arc::clone(epoch));
    }

    fn forget(&self, used: &str) {
        let mut value = self.value();
        if value.as_deref() == Some(used) {
            *value = None;
        }
    }
}

impl Inner {
    pub(crate) async fn auth_epoch(&self, deadline: Instant) -> Result<Arc<str>, Error> {
        self.check_open()?;
        if Instant::now() >= deadline {
            let error = Error::from_kind(ErrorKind::DeadlineExceeded);
            return Err(transport_error("discover authentication epoch", error));
        }
        if let Some(value) = self.epoch.current() {
            return Ok(value);
        }
        let _loading = bounded(deadline, async { Ok(self.epoch.loading.lock().await) })
            .await
            .map_err(|error| transport_error("wait for authentication epoch", error))?;
        self.check_open()?;
        if let Some(value) = self.epoch.current() {
            return Ok(value);
        }
        match self.fetch_auth_epoch(deadline).await {
            Ok(value) => {
                let value = Arc::from(value);
                self.epoch.store(&value);
                Ok(value)
            }
            Err(error) if error.is_not_sent() => Err(error),
            Err(error) => Err(Error::not_sent(
                "discover authentication epoch",
                Some(error),
            )),
        }
    }

    async fn fetch_auth_epoch(&self, deadline: Instant) -> Result<String, Error> {
        let request = Outgoing {
            method: Method::GET,
            target: PATH_AUTH_EPOCH.to_owned(),
            headers: HeaderMap::new(),
            body: Vec::new(),
        };
        self.check_probe_route(&Method::GET, PATH_AUTH_EPOCH)?;
        let mut incoming = bounded(
            deadline,
            self.transport.send(&self.base, &request, deadline),
        )
        .await
        .map_err(|error| transport_error("discover authentication epoch", error))?;
        if let Some(refusal) = super::exchange::redirect_refusal(&self.base, &incoming) {
            return Err(transport_error("discover authentication epoch", refusal));
        }
        if incoming.status != 200 {
            let retry_after = retry_after_of(&incoming.headers);
            let payload =
                read_error_body_capped(&mut incoming.body, deadline, RESPONSE_MAX_BYTES).await;
            return Err(Error::http(
                HttpError::new(
                    incoming.status,
                    PATH_AUTH_EPOCH,
                    &truncate_error_body(payload.bytes()),
                )
                .with_retry_after(retry_after),
            ));
        }
        let payload = read_capped(&mut incoming.body, deadline, RESPONSE_MAX_BYTES)
            .await
            .map_err(|error| match error {
                ReadError::TooLarge { .. } => Error::from_kind(ErrorKind::ResponseTooLarge {
                    limit: Some(RESPONSE_MAX_BYTES),
                }),
                ReadError::Body(error) => transport_error("read authentication epoch", error),
            })?;
        parse_epoch(&payload)
    }

    pub(crate) fn should_refresh(
        &self,
        nonce: &str,
        error: &HttpError,
        refreshed: &mut bool,
    ) -> bool {
        if error.status() != 401 || error.code() != Some(AUTH_EPOCH_MISMATCH_CODE) {
            return false;
        }
        let Some((used, _)) = nonce.split_once('.') else {
            return false;
        };
        if !valid_epoch(used) {
            return false;
        }
        self.epoch.forget(used);
        !std::mem::replace(refreshed, true)
    }
}

fn parse_epoch(payload: &[u8]) -> Result<String, Error> {
    let document: EpochDocument =
        json::decode(payload).map_err(|_| Error::message("invalid authentication epoch JSON"))?;
    if !valid_epoch(&document.epoch) {
        return Err(Error::message("invalid authentication epoch format"));
    }
    Ok(document.epoch)
}
