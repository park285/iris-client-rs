#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONNECTION, CONTENT_LENGTH, HOST};
use http::{HeaderValue, Uri};
use http_body::{Body as _, Frame, SizeHint};
use hyper::body::Incoming as HyperBody;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use super::h3::join_host_port;
use super::{Body, Driver, FramePoll, Incoming, Outgoing, spawn_driver, transport_failure};
use crate::endpoint::BaseEndpoint;
use crate::error::Error;

const DIAL_TIMEOUT: Duration = Duration::from_secs(3);
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_HTTP_PORT: u16 = 80;
const DEFAULT_HTTPS_PORT: u16 = 443;

pub struct Http1Transport;

pub struct Stream {
    inner: HyperBody,
    _driver: Driver,
}

impl Stream {
    pub(crate) fn poll_frame(&mut self, context: &mut Context<'_>) -> FramePoll {
        Pin::new(&mut self.inner)
            .poll_frame(context)
            .map_err(transport_failure)
    }

    pub(crate) fn size_hint(&self) -> SizeHint {
        http_body::Body::size_hint(&self.inner)
    }
}

struct Chunks {
    chunks: VecDeque<Bytes>,
    length: u64,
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

fn port_of(base: &BaseEndpoint) -> Result<u16, Error> {
    let default = if base.scheme() == "https" {
        DEFAULT_HTTPS_PORT
    } else {
        DEFAULT_HTTP_PORT
    };
    base.port().map_or(Ok(default), |port| {
        port.parse()
            .map_err(|_| Error::message(format!("invalid port {port:?}")))
    })
}

impl Http1Transport {
    async fn connect(base: &BaseEndpoint) -> Result<TcpStream, Error> {
        let port = port_of(base)?;
        let addresses = iris_h3::resolve(base.hostname(), port, base.host().starts_with('['))
            .await
            .map_err(transport_failure)?;
        let target = join_host_port(base.hostname(), port);
        tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(addresses.as_slice()))
            .await
            .map_err(|_| Error::message(format!("connect {target}: timed out")))?
            .map_err(|error| Error::caused(format!("connect {target}"), error))
    }

    pub(crate) async fn send(
        &self,
        base: &BaseEndpoint,
        request: &Outgoing,
    ) -> Result<Incoming, Error> {
        let stream = Self::connect(base).await?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(transport_failure)?;
        let driver = spawn_driver(async move {
            let _ = connection.await;
        });
        let message = message(base, request)?;
        let response = tokio::time::timeout(HEADER_TIMEOUT, sender.send_request(message))
            .await
            .map_err(|_| Error::message("response headers timed out"))?
            .map_err(transport_failure)?;
        let (parts, body) = response.into_parts();
        Ok(Incoming {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: Body::Http1(Stream {
                inner: body,
                _driver: driver,
            }),
        })
    }
}

fn message(base: &BaseEndpoint, request: &Outgoing) -> Result<http::Request<Chunks>, Error> {
    let target: Uri = format!("{}{}", base.path(), request.target)
        .parse()
        .map_err(|error| Error::caused("build iris request", error))?;
    let length = request.body_length();
    let mut message = http::Request::new(Chunks {
        chunks: request.body.iter().cloned().collect(),
        length: length as u64,
    });
    *message.method_mut() = request.method.clone();
    *message.uri_mut() = target;
    *message.headers_mut() = request.headers.clone();
    let host = HeaderValue::from_str(base.host())
        .map_err(|error| Error::caused("build iris request", error))?;
    message.headers_mut().insert(HOST, host);
    message
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    if length > 0 {
        message
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(length));
    }
    Ok(message)
}
