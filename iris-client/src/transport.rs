mod h3;
mod http1;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::mem::DropGuard;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::CONTENT_LENGTH;
use http::{HeaderMap, HeaderValue, Method, Request, Uri};
use http_body::{Frame, SizeHint};
use http_body_util::BodyExt;
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use self::h3::H3Transport;
use crate::endpoint::BaseEndpoint;
use crate::error::{Error, ErrorKind};
use crate::multipart::MultipartBody;
pub use iris_h3::{DialGuard, GuardError, GuardFuture};

pub struct Outgoing<'a> {
    pub method: Method,
    pub target: &'a str,
    pub headers: HeaderMap,
    pub body: Chunks,
}

impl<'a> Outgoing<'a> {
    pub fn get(target: &'a str) -> Self {
        Self {
            method: Method::GET,
            target,
            headers: HeaderMap::new(),
            body: Chunks::Single(None),
        }
    }

    fn into_message(self, prefix: &str) -> Result<Request<Chunks>, Error> {
        let uri = Uri::try_from([prefix, self.target].concat())
            .map_err(|error| Error::caused("build iris request", error))?;
        let length = self.body.remaining();
        let mut message = Request::new(self.body);
        *message.method_mut() = self.method;
        *message.uri_mut() = uri;
        *message.headers_mut() = self.headers;
        if length > 0 {
            message
                .headers_mut()
                .insert(CONTENT_LENGTH, HeaderValue::from(length));
        }
        Ok(message)
    }
}

#[derive(Clone)]
pub enum Chunks {
    Single(Option<Bytes>),
    Multipart { body: MultipartBody, remaining: u64 },
}

impl Chunks {
    fn remaining(&self) -> u64 {
        match self {
            Self::Single(data) => data.as_ref().map_or(0, |bytes| bytes.len() as u64),
            Self::Multipart { remaining, .. } => *remaining,
        }
    }
}

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = Infallible;

    #[inline]
    fn poll_frame(
        self: Pin<&mut Self>,
        _context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let chunk = match self.get_mut() {
            Self::Single(data) => data.take(),
            Self::Multipart { body, remaining } => body
                .next()
                .inspect(|chunk| *remaining -= chunk.len() as u64),
        };
        Poll::Ready(chunk.map(|data| Ok(Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining() == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining())
    }
}

type Driver = DropGuard<JoinHandle<()>, fn(JoinHandle<()>)>;

pub struct Incoming {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Body,
}

pub fn content_length(headers: &HeaderMap) -> Option<usize> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let length = values.next()?;
    if values.next().is_some() || !length.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    length.to_str().ok()?.parse().ok()
}

pub enum Body {
    H3(Box<iris_h3::RecvBody>),
    Http1 {
        stream: hyper::body::Incoming,
        _driver: Driver,
    },
}

impl Body {
    pub(crate) async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        while let Some(frame) = self.frame().await {
            if let Ok(data) = frame?.into_data() {
                return Ok(Some(data));
            }
        }
        Ok(None)
    }
}

impl http_body::Body for Body {
    type Data = Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Error>>> {
        match self.get_mut() {
            Self::H3(stream) => Pin::new(stream)
                .poll_frame(context)
                .map_err(transport_failure),
            Self::Http1 { stream, .. } => Pin::new(stream)
                .poll_frame(context)
                .map_err(transport_failure),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::H3(stream) => stream.size_hint(),
            Self::Http1 { stream, .. } => stream.size_hint(),
        }
    }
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

pub fn transport_failure(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    if std::error::Error::source(&error).is_some() {
        return Error::message(crate::error::chain_text(&error));
    }
    Error::foreign(error)
}
