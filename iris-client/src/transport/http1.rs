use std::pin::Pin;
use std::task::Context;

use http::HeaderValue;
use http::header::{CONNECTION, HOST};
use http_body::{Body as _, SizeHint};
use hyper::body::Incoming as HyperBody;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::Instant;

use super::{Body, Chunks, Driver, FramePoll, Incoming, Outgoing, spawn_driver, transport_failure};
use crate::endpoint::{BaseEndpoint, join_host_port};
use crate::error::{Error, ErrorKind};

const DEFAULT_HTTP_PORT: u16 = 80;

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

const fn port_of(base: &BaseEndpoint) -> u16 {
    match base.port() {
        Some(port) => port.get(),
        None => DEFAULT_HTTP_PORT,
    }
}

impl Http1Transport {
    async fn connect(base: &BaseEndpoint, deadline: Instant) -> Result<TcpStream, Error> {
        let port = port_of(base);
        let addresses = tokio::time::timeout_at(
            deadline,
            iris_h3::resolve(base.hostname(), port, base.host().starts_with('[')),
        )
        .await
        .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
        .map_err(transport_failure)?;
        let target = join_host_port(base.hostname(), port);
        tokio::time::timeout_at(deadline, TcpStream::connect(addresses.as_slice()))
            .await
            .map_err(|_| {
                Error::from_kind(ErrorKind::DeadlineExceeded).context(format!("connect {target}"))
            })?
            .map_err(|error| Error::caused(format!("connect {target}"), error))
    }

    pub(crate) async fn send(
        &self,
        base: &BaseEndpoint,
        request: Outgoing<'_>,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        let stream = Self::connect(base, deadline).await?;
        let (mut sender, connection) = tokio::time::timeout_at(
            deadline,
            hyper::client::conn::http1::handshake(TokioIo::new(stream)),
        )
        .await
        .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
        .map_err(transport_failure)?;
        let driver = spawn_driver(async move {
            let _ = connection.await;
        });
        let message = message(base, request)?;
        let response = tokio::time::timeout_at(deadline, sender.send_request(message))
            .await
            .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded).context("response headers"))?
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

fn message(base: &BaseEndpoint, request: Outgoing<'_>) -> Result<http::Request<Chunks>, Error> {
    let mut message = request.into_message(base.path())?;
    let host = HeaderValue::from_str(base.host())
        .map_err(|error| Error::caused("build iris request", error))?;
    message.headers_mut().insert(HOST, host);
    message
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    Ok(message)
}
