use std::convert::Infallible;
use std::mem::DropGuard;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::CONTENT_LENGTH;
use http::{HeaderMap, HeaderValue, Method, Request, Uri};
use http_body::{Frame, SizeHint};
use http_body_util::BodyExt;
use tokio::task::JoinHandle;

use super::failure::transport_failure;
use crate::error::Error;
use crate::multipart::MultipartBody;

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

    pub(super) fn into_message(self, prefix: &str) -> Result<Request<Chunks>, Error> {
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

pub(super) type Driver = DropGuard<JoinHandle<()>, fn(JoinHandle<()>)>;

pub struct Incoming {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Body,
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
