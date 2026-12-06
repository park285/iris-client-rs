#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::io;
use std::mem::DropGuard;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

use crate::client::LONGEST_WAIT;
use crate::endpoint;
use crate::error::{Error, chain_text};
use crate::transport::{DialGuard, GuardError, GuardFuture};

const DEFAULT_TTL: Duration = Duration::from_secs(60);
const DEFAULT_RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
const FAILED_REFRESH_RETRY: Duration = Duration::from_secs(5);

pub type Lookup<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send + 'a>>;

pub trait Resolve: Send + Sync {
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a>;
}

struct SystemResolver;

impl Resolve for SystemResolver {
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a> {
        Box::pin(async move {
            Ok(tokio::net::lookup_host((host, 0))
                .await?
                .map(|address| address.ip())
                .collect())
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialGuardOptions {
    pub ttl: Duration,
    pub resolve_timeout: Duration,
}

impl Default for DialGuardOptions {
    fn default() -> Self {
        Self {
            ttl: DEFAULT_TTL,
            resolve_timeout: DEFAULT_RESOLVE_TIMEOUT,
        }
    }
}

struct Allowset {
    allowed: HashSet<IpAddr>,
    expires_at: Option<Instant>,
    refresh: Option<watch::Receiver<()>>,
}

struct State {
    host: String,
    ttl: Duration,
    resolve_timeout: Duration,
    resolver: Arc<dyn Resolve>,
    allowset: Mutex<Allowset>,
}

#[derive(Clone)]
pub struct BaseUrlDialGuard {
    state: Arc<State>,
}

impl fmt::Debug for BaseUrlDialGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BaseUrlDialGuard")
            .field("host", &self.state.host)
            .field("ttl", &self.state.ttl)
            .finish_non_exhaustive()
    }
}

fn allowset(addresses: &[IpAddr]) -> HashSet<IpAddr> {
    addresses.iter().map(IpAddr::to_canonical).collect()
}

fn guard_host(base_url: &str) -> Result<String, Error> {
    let base = endpoint::parse(base_url).map_err(|message| {
        Error::message(format!("iris: parse H3 dial guard base URL: {message}"))
    })?;
    if base.scheme() != "https" {
        return Err(Error::message(
            "iris: H3 dial guard base URL must use https",
        ));
    }
    Ok(base.hostname().to_owned())
}

impl BaseUrlDialGuard {
    pub async fn new(base_url: &str, options: DialGuardOptions) -> Result<Self, Error> {
        Self::with_resolver(base_url, options, Arc::new(SystemResolver)).await
    }

    pub(crate) async fn with_resolver(
        base_url: &str,
        options: DialGuardOptions,
        resolver: Arc<dyn Resolve>,
    ) -> Result<Self, Error> {
        let host = guard_host(base_url).map_err(|error| error.context("parse base URL host"))?;
        let positive = |value: Duration, fallback| {
            if value.is_zero() {
                fallback
            } else {
                value.min(LONGEST_WAIT)
            }
        };
        let state = Arc::new(State {
            host,
            ttl: positive(options.ttl, DEFAULT_TTL),
            resolve_timeout: positive(options.resolve_timeout, DEFAULT_RESOLVE_TIMEOUT),
            resolver,
            allowset: Mutex::new(Allowset {
                allowed: HashSet::new(),
                expires_at: None,
                refresh: None,
            }),
        });
        if let Ok(literal) = state.host.parse::<IpAddr>() {
            state.lock().allowed = allowset(&[literal]);
            return Ok(Self { state });
        }
        let allowed = state.resolve().await.map_err(|error| {
            let message = format!("iris: resolve H3 dial guard host {}", state.host);
            Error::wrap(message, vec![error]).context("initialize h3 dial guard")
        })?;
        {
            let mut current = state.lock();
            current.allowed = allowed;
            current.expires_at = Some(Instant::now() + state.ttl);
        }
        Ok(Self { state })
    }

    pub async fn allow(&self, address: IpAddr) -> Result<(), Error> {
        let key = address.to_canonical();
        let refresh = State::begin_refresh(&self.state);
        if self.state.permits(key) {
            return Ok(());
        }
        if let Some(mut done) = refresh {
            let _ = done.changed().await;
            if self.state.permits(key) {
                return Ok(());
            }
        }
        Err(Error::message(format!(
            "iris: H3 egress denied for host {} and IP {address}",
            self.state.host
        )))
    }
}

impl State {
    fn lock(&self) -> std::sync::MutexGuard<'_, Allowset> {
        self.allowset.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn permits(&self, key: IpAddr) -> bool {
        self.lock().allowed.contains(&key)
    }

    async fn resolve(&self) -> Result<HashSet<IpAddr>, Error> {
        let addresses =
            tokio::time::timeout(self.resolve_timeout, self.resolver.lookup(&self.host))
                .await
                .map_err(|_| Error::sentinel(crate::error::Sentinel::DeadlineExceeded))
                .and_then(|lookup| lookup.map_err(Error::foreign))
                .map_err(|error| error.context("resolve host"))?;
        let allowed = allowset(&addresses);
        if allowed.is_empty() {
            return Err(Error::message("DNS returned no IP addresses"));
        }
        Ok(allowed)
    }

    fn begin_refresh(state: &Arc<Self>) -> Option<watch::Receiver<()>> {
        let mut current = state.lock();
        let expired = current
            .expires_at
            .is_some_and(|expires_at| Instant::now() >= expires_at);
        if !expired {
            return None;
        }
        if let Some(refresh) = &current.refresh {
            return Some(refresh.clone());
        }
        let (sender, receiver) = watch::channel(());
        current.refresh = Some(receiver.clone());
        drop(current);
        let task_state = Arc::clone(state);
        tokio::spawn(async move {
            let finished = Arc::clone(&task_state);
            let mut done = DropGuard::new((sender, false), move |(sender, refreshed)| {
                finished.finish_refresh(refreshed);
                sender.send_replace(());
            });
            match task_state.resolve().await {
                Ok(allowed) => {
                    task_state.lock().allowed = allowed;
                    done.1 = true;
                }
                Err(error) => tracing::warn!(
                    host = %task_state.host,
                    err = chain_text(&error),
                    "H3 dial guard DNS refresh failed; keeping stale allowset"
                ),
            }
        });
        Some(receiver)
    }

    fn finish_refresh(&self, refreshed: bool) {
        let mut current = self.lock();
        let valid_for = if refreshed {
            self.ttl
        } else {
            self.ttl.min(FAILED_REFRESH_RETRY)
        };
        current.expires_at = Some(Instant::now() + valid_for);
        current.refresh = None;
    }
}

impl DialGuard for BaseUrlDialGuard {
    fn check(&self, address: IpAddr) -> GuardFuture<'_> {
        Box::pin(async move {
            self.allow(address)
                .await
                .map_err(|error| Box::new(error) as GuardError)
        })
    }
}
