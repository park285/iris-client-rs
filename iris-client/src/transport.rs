mod h3;
mod http1;

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::mem::DropGuard;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::{HeaderMap, Method};
use http_body::{Frame, SizeHint};
use http_body_util::BodyExt;
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use self::h3::{H3Settings, H3Transport, is_loopback_host};
pub use self::http1::Http1Transport;
use crate::endpoint::BaseEndpoint;
use crate::error::Error;
pub use iris_h3::{DialGuard, GuardError, GuardFuture};

pub struct Outgoing {
    pub method: Method,
    pub target: String,
    pub headers: HeaderMap,
    pub body: Vec<Bytes>,
}

impl Outgoing {
    pub(crate) fn body_length(&self) -> usize {
        self.body.iter().map(Bytes::len).sum()
    }
}

pub struct Chunks {
    pub chunks: VecDeque<Bytes>,
    pub length: u64,
}

impl Chunks {
    pub fn from_outgoing(request: &Outgoing) -> Self {
        let length = u64::try_from(request.body_length()).unwrap_or(u64::MAX);
        Self {
            chunks: request.body.iter().cloned().collect(),
            length,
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
        let this = self.get_mut();
        Poll::Ready(this.chunks.pop_front().map(|chunk| {
            this.length = this
                .length
                .saturating_sub(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
            Ok(Frame::data(chunk))
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.chunks.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.length)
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
    pub(crate) async fn send(
        &self,
        base: &BaseEndpoint,
        request: &Outgoing,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        match self {
            Self::H3(transport) => transport.send(base, request, deadline).await,
            Self::Http1(transport) => transport.send(base, request, deadline).await,
        }
    }

    pub(crate) async fn close(&self) {
        if let Self::H3(transport) = self {
            transport.close().await;
        }
    }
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
