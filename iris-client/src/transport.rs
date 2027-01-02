mod failure;
mod h3;
mod http1;
mod message;
#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;

use http::HeaderMap;
use http::header::CONTENT_LENGTH;
use tokio::time::Instant;

pub use self::h3::H3Transport;
use crate::endpoint::BaseEndpoint;
use crate::error::{Error, ErrorKind};
pub use iris_h3::{DialGuard, GuardError, GuardFuture};
pub use message::{Body, Chunks, Incoming, Outgoing};

pub fn content_length(headers: &HeaderMap) -> Option<usize> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let length = values.next()?;
    if values.next().is_some() || !length.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    length.to_str().ok()?.parse().ok()
}

pub enum Transport {
    H3(Box<H3Transport>),
    Http1,
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::H3(_) => f.write_str("Transport::H3"),
            Self::Http1 => f.write_str("Transport::Http1"),
        }
    }
}

impl Transport {
    pub(crate) fn send(
        &self,
        base: &BaseEndpoint,
        request: Outgoing<'_>,
        deadline: Instant,
    ) -> impl Future<Output = Result<Incoming, Error>> + Send {
        bounded(deadline, async move {
            check_send_deadline(deadline)?;
            match self {
                Self::H3(transport) => transport.send(base, request, deadline).await,
                Self::Http1 => http1::send(base, request, deadline).await,
            }
        })
    }
}

pub fn check_send_deadline(deadline: Instant) -> Result<(), Error> {
    if Instant::now() >= deadline {
        return Err(Error::not_sent(
            "",
            Some(Error::from_kind(ErrorKind::DeadlineExceeded)),
        ));
    }
    Ok(())
}

pub async fn bounded<T>(
    deadline: Instant,
    future: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout_at(deadline, future)
        .await
        .unwrap_or_else(|_| Err(Error::from_kind(ErrorKind::DeadlineExceeded)))
}
