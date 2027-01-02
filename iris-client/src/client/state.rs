use crate::endpoint::BaseEndpoint;
use crate::error::Error;
use crate::hmac::Signer;
use crate::transport::Transport;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

pub(super) struct Inner {
    pub(super) base: BaseEndpoint,
    pub(super) signer: Signer,
    pub(super) transport: Transport,
    pub(super) timeout: Duration,
    pub(super) http1_probe_only: bool,
    pub(super) epoch: Epoch,
    pub(super) closed: AtomicBool,
    pub(super) closing: tokio::sync::Mutex<Closing>,
}

pub(super) enum Closing {
    Pending,
    Running(tokio::task::JoinHandle<()>),
    Complete,
}

impl Inner {
    pub(super) async fn close_transport(self: Arc<Self>) {
        if let Transport::H3(transport) = &self.transport {
            transport.close().await;
        }
    }

    pub(super) fn check_open(&self) -> Result<(), Error> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::not_sent("", Some(Error::closed(None))));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Epoch {
    value: Mutex<Option<Arc<str>>>,
    pub(super) loading: tokio::sync::Mutex<()>,
}

impl Epoch {
    fn value(&self) -> MutexGuard<'_, Option<Arc<str>>> {
        self.value.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn current(&self) -> Option<Arc<str>> {
        self.value().clone()
    }

    pub(super) fn store(&self, epoch: &Arc<str>) {
        *self.value() = Some(Arc::clone(epoch));
    }

    pub(super) fn forget(&self, used: &str) {
        let mut value = self.value();
        if value.as_deref() == Some(used) {
            *value = None;
        }
    }
}
