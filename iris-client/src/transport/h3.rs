#[cfg(test)]
mod tests;

use std::net::IpAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Context;
use std::time::Duration;

use http::header::CONTENT_LENGTH;
use http::{HeaderValue, Uri};
use http_body::{Body as _, SizeHint};
use iris_h3::{Client, ClientOptions, Kind, QuicSettings, RecvBody, TrustAnchors};
use tokio::time::Instant;

use super::{Body, Chunks, DialGuard, FramePoll, Incoming, Outgoing, transport_failure};
use crate::endpoint::BaseEndpoint;
use crate::error::{Error, ErrorKind};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_PORT: u16 = 443;

pub struct H3Settings<'a> {
    pub ca_file: Option<&'a Path>,
    pub server_name: Option<&'a str>,
    pub guard: Option<Arc<dyn DialGuard>>,
}

pub struct H3Transport {
    client: Client,
    authority: String,
}

pub struct Stream(RecvBody);

impl Stream {
    pub(crate) fn poll_frame(&mut self, context: &mut Context<'_>) -> FramePoll {
        Pin::new(&mut self.0)
            .poll_frame(context)
            .map_err(transport_failure)
    }

    pub(crate) fn size_hint(&self) -> SizeHint {
        http_body::Body::size_hint(&self.0)
    }
}

fn load_trust_anchors(ca_file: Option<&Path>) -> Result<TrustAnchors, Error> {
    let ca_file = ca_file.ok_or_else(|| Error::from_kind(ErrorKind::MissingH3CaCertFile))?;
    iris_h3::load_trust_anchors(ca_file).map_err(|error| Error::caused("iris", error))
}

pub fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

const fn port_of(base: &BaseEndpoint) -> u16 {
    match base.port() {
        Some(port) => port.get(),
        None => DEFAULT_PORT,
    }
}

impl H3Transport {
    pub(crate) fn new(settings: H3Settings<'_>, base: &BaseEndpoint) -> Result<Self, Error> {
        let anchors = load_trust_anchors(settings.ca_file)?;
        let config =
            iris_h3::client_config(&anchors, QuicSettings::STACK).map_err(transport_failure)?;
        let port = port_of(base);
        let options = ClientOptions {
            host: base.hostname().to_owned(),
            port,
            server_name: settings.server_name.map(str::to_owned),
            guard: settings.guard,
            handshake_timeout: Some(HANDSHAKE_TIMEOUT),
        };
        Ok(Self {
            authority: join_host_port(base.hostname(), port),
            client: Client::new(config, options),
        })
    }

    fn failure(&self, error: iris_h3::Error) -> Error {
        let authority = &self.authority;
        match error.kind() {
            Kind::Resolve => Error::not_sent(
                format!("resolve h3 dial addr {authority}"),
                Some(transport_failure(error)),
            ),
            Kind::Unusable => Error::h3_egress_denied(
                true,
                Some(transport_failure(error).context(format!("reject h3 dial addr {authority}"))),
            ),
            Kind::Denied => Error::h3_egress_denied(true, Some(transport_failure(error))),
            Kind::Protocol => Error::caused("iris", error),
            Kind::Closed => Error::closed(Some(transport_failure(error))),
            _ => transport_failure(error),
        }
    }

    pub(crate) async fn send(
        &self,
        base: &BaseEndpoint,
        request: &Outgoing,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        let message = message(base, request)?;
        let response = tokio::time::timeout_at(deadline, self.client.send(message))
            .await
            .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
            .map_err(|error| self.failure(error))?;
        Ok(Incoming {
            status: response.head.status.as_u16(),
            headers: response.head.headers,
            body: Body::H3(Box::new(Stream(response.body))),
        })
    }

    pub(crate) async fn close(&self) {
        self.client.close().await;
    }
}

fn message(base: &BaseEndpoint, request: &Outgoing) -> Result<http::Request<Chunks>, Error> {
    let uri: Uri = format!("{}{}", base.as_str(), request.target)
        .parse()
        .map_err(|error| Error::caused("build iris request", error))?;
    let mut message = http::Request::new(Chunks::from_outgoing(request));
    *message.method_mut() = request.method.clone();
    *message.uri_mut() = uri;
    *message.headers_mut() = request.headers.clone();
    if !request.body.is_empty() {
        message
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(request.body_length()));
    }
    Ok(message)
}

pub fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}
