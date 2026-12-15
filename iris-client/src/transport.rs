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

pub use self::h3::{H3Settings, H3Transport};
pub use self::http1::Http1Transport;
use crate::endpoint::BaseEndpoint;
use crate::error::{Error, ErrorKind};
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
        let uri = Uri::try_from(format!("{prefix}{}", self.target))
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
    Multipart {
        parts: std::vec::IntoIter<Bytes>,
        remaining: u64,
    },
}

impl Chunks {
    pub fn multipart(chunks: Vec<Bytes>) -> Self {
        let length = chunks.iter().map(Bytes::len).sum::<usize>();
        Self::Multipart {
            parts: chunks.into_iter(),
            remaining: u64::try_from(length).unwrap_or(u64::MAX),
        }
    }

    fn remaining(&self) -> u64 {
        match self {
            Self::Single(data) => data.as_ref().map_or(0, |bytes| bytes.len() as u64),
            Self::Multipart { remaining, .. } => *remaining,
        }
    }

    fn next(&mut self) -> Option<Bytes> {
        match self {
            Self::Single(data) => data.take(),
            Self::Multipart { parts, remaining } => {
                let chunk = parts.next()?;
                *remaining -= chunk.len() as u64;
                Some(chunk)
            }
        }
    }
}

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(self.get_mut().next().map(|chunk| Ok(Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining() == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining())
    }
}

type FramePoll = Poll<Option<Result<Frame<Bytes>, Error>>>;

pub struct Incoming {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Body,
}

pub enum Body {
    H3(Box<h3::Stream>),
    Http1(http1::Stream),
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

    fn poll_frame(self: Pin<&mut Self>, context: &mut Context<'_>) -> FramePoll {
        match self.get_mut() {
            Self::H3(stream) => stream.poll_frame(context),
            Self::Http1(stream) => stream.poll_frame(context),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::H3(stream) => stream.size_hint(),
            Self::Http1(stream) => stream.size_hint(),
        }
    }
}

pub enum Transport {
    H3(Box<H3Transport>),
    Http1(Http1Transport),
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::H3(_) => f.write_str("Transport::H3"),
            Self::Http1(_) => f.write_str("Transport::Http1"),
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
                Self::Http1(transport) => transport.send(base, request, deadline).await,
            }
        })
    }

    pub(crate) async fn close(&self) {
        if let Self::H3(transport) = self {
            transport.close().await;
        }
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

pub type Driver = DropGuard<JoinHandle<()>, fn(JoinHandle<()>)>;

pub fn spawn_driver(task: impl Future<Output = ()> + Send + 'static) -> Driver {
    DropGuard::new(tokio::spawn(task), |handle| handle.abort())
}

pub fn transport_failure(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    if std::error::Error::source(&error).is_some() {
        return Error::message(crate::error::chain_text(&error));
    }
    Error::foreign(error)
}
