use std::num::NonZeroU16;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iris_h3::DialGuard;
use iris_h3::{Client, ClientOptions, Kind, QuicSettings};
use tokio::time::Instant;

use super::{
    failure::transport_failure,
    message::{Body, Incoming, Outgoing},
};
use crate::endpoint::{BaseEndpoint, join_host_port};
use crate::error::{Error, ErrorKind};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_PORT: u16 = 443;

pub struct H3Transport {
    client: Client,
    authority: String,
}

impl H3Transport {
    pub(crate) fn new(
        base: &BaseEndpoint,
        ca_file: Option<&Path>,
        server_name: Option<String>,
        guard: Option<Arc<dyn DialGuard>>,
    ) -> Result<Self, Error> {
        let ca_file = ca_file.ok_or_else(|| Error::from_kind(ErrorKind::MissingH3CaCertFile))?;
        let anchors =
            iris_h3::load_trust_anchors(ca_file).map_err(|error| Error::caused("iris", error))?;
        let config =
            iris_h3::client_config(&anchors, QuicSettings::STACK).map_err(transport_failure)?;
        let port = base.port().map_or(DEFAULT_PORT, NonZeroU16::get);
        let mut options = ClientOptions::new(base.hostname(), port);
        options.server_name = server_name;
        options.guard = guard;
        options.handshake_timeout = Some(HANDSHAKE_TIMEOUT);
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
            Kind::TimedOut => Error::from_kind(ErrorKind::DeadlineExceeded)
                .context(format!("h3 transport timeout for {authority}")),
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
        request: Outgoing<'_>,
        deadline: Instant,
    ) -> Result<Incoming, Error> {
        let message = request.into_message(base.as_str())?;
        let response = tokio::time::timeout_at(deadline, self.client.send(message))
            .await
            .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))?
            .map_err(|error| self.failure(error))?;
        Ok(Incoming {
            status: response.head.status.as_u16(),
            headers: response.head.headers,
            body: Body::H3(Box::new(response.body)),
        })
    }

    pub(crate) async fn close(&self) {
        self.client.close().await;
    }
}
