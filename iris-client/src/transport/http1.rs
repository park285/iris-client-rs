use std::mem::DropGuard;
use std::num::NonZeroU16;

use http::HeaderValue;
use http::header::{CONNECTION, HOST};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::Instant;

use super::{
    failure::transport_failure,
    message::{Body, Chunks, Driver, Incoming, Outgoing},
};
use crate::endpoint::{BaseEndpoint, join_host_port};
use crate::error::{Error, ErrorKind};

const DEFAULT_HTTP_PORT: u16 = 80;

async fn connect(base: &BaseEndpoint, deadline: Instant) -> Result<TcpStream, Error> {
    let port = base.port().map_or(DEFAULT_HTTP_PORT, NonZeroU16::get);
    let addresses = tokio::time::timeout_at(
        deadline,
        iris_h3::resolve(base.hostname(), port, base.host().starts_with('[')),
    )
    .await
    .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
    .map_err(transport_failure)?;
    let context = || format!("connect {}", join_host_port(base.hostname(), port));
    tokio::time::timeout_at(deadline, TcpStream::connect(addresses.as_slice()))
        .await
        .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded).context(context()))?
        .map_err(|error| Error::caused(context(), error))
}

pub(super) async fn send(
    base: &BaseEndpoint,
    request: Outgoing<'_>,
    deadline: Instant,
) -> Result<Incoming, Error> {
    let stream = connect(base, deadline).await?;
    let (mut sender, connection) = tokio::time::timeout_at(
        deadline,
        hyper::client::conn::http1::handshake(TokioIo::new(stream)),
    )
    .await
    .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
    .map_err(transport_failure)?;
    let task = tokio::spawn(async move {
        let _ = connection.await;
    });
    let driver: Driver = DropGuard::new(task, |handle| handle.abort());
    let message = message(base, request)?;
    let response = tokio::time::timeout_at(deadline, sender.send_request(message))
        .await
        .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded).context("response headers"))?
        .map_err(transport_failure)?;
    let (parts, body) = response.into_parts();
    Ok(Incoming {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: Body::Http1 {
            stream: body,
            _driver: driver,
        },
    })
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
