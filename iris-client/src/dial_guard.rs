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

use iris_h3::CanonicalIp;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::client::LONGEST_WAIT;
use crate::endpoint;
use crate::error::{Error, ErrorKind, chain_text};
use crate::transport::{DialGuard, GuardError, GuardFuture};

const DEFAULT_TTL: Duration = Duration::from_secs(60);
const DEFAULT_MAX_STALE: Duration = Duration::from_mins(5);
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
#[non_exhaustive]
pub struct DialGuardOptions {
    pub ttl: Duration,
    pub max_stale: Duration,
    pub resolve_timeout: Duration,
}

impl DialGuardOptions {
    pub const fn new() -> Self {
        Self {
            ttl: DEFAULT_TTL,
            max_stale: DEFAULT_MAX_STALE,
            resolve_timeout: DEFAULT_RESOLVE_TIMEOUT,
        }
    }

    #[must_use]
    pub const fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    #[must_use]
    pub const fn with_max_stale(mut self, max_stale: Duration) -> Self {
        self.max_stale = max_stale;
        self
    }

    #[must_use]
    pub const fn with_resolve_timeout(mut self, resolve_timeout: Duration) -> Self {
        self.resolve_timeout = resolve_timeout;
        self
    }
}

impl Default for DialGuardOptions {
    fn default() -> Self {
        Self::new()
    }
}

struct Allowset {
    allowed: HashSet<IpAddr>,
    expires_at: Option<Instant>,
    refreshed_at: Option<Instant>,
    refresh: Option<watch::Receiver<()>>,
}

struct State {
    host: String,
    options: DialGuardOptions,
    resolver: Arc<dyn Resolve>,
    allowset: Mutex<Allowset>,
}

enum Decision {
    Allow,
    Wait(watch::Receiver<()>),
    Deny,
}

#[derive(Clone)]
pub struct BaseUrlDialGuard {
    state: Arc<State>,
}

impl fmt::Debug for BaseUrlDialGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BaseUrlDialGuard")
            .field("host", &self.state.host)
            .field("ttl", &self.state.options.ttl)
            .field("max_stale", &self.state.options.max_stale)
            .finish_non_exhaustive()
    }
}

fn allowset(addresses: &[IpAddr]) -> HashSet<IpAddr> {
    addresses.iter().map(IpAddr::to_canonical).collect()
}

fn guard_host(base_url: &str) -> Result<String, Error> {
    let base = endpoint::parse(base_url).map_err(|message| {
        Error::invalid_input(format!("iris: parse H3 dial guard base URL: {message}"))
    })?;
    if base.scheme() != "https" {
        return Err(Error::invalid_input(
            "iris: H3 dial guard base URL must use https",
        ));
    }
    Ok(base.hostname().to_owned())
}

fn validate_options(options: DialGuardOptions) -> Result<DialGuardOptions, Error> {
    if options.ttl.is_zero() {
        return Err(Error::invalid_input(
            "iris: H3 dial guard ttl must be positive",
        ));
    }
    if options.max_stale.is_zero() {
        return Err(Error::invalid_input(
            "iris: H3 dial guard max_stale must be positive",
        ));
    }
    if options.resolve_timeout.is_zero() {
        return Err(Error::invalid_input(
            "iris: H3 dial guard resolve_timeout must be positive",
        ));
    }
    if options.max_stale < options.ttl {
        return Err(Error::invalid_input(
            "iris: H3 dial guard max_stale must be at least ttl",
        ));
    }
    Ok(DialGuardOptions {
        ttl: options.ttl.min(LONGEST_WAIT),
        max_stale: options.max_stale.min(LONGEST_WAIT),
        resolve_timeout: options.resolve_timeout.min(LONGEST_WAIT),
    })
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
        let state = Arc::new(State {
            host,
            options: validate_options(options)?,
            resolver,
            allowset: Mutex::new(Allowset {
                allowed: HashSet::new(),
                expires_at: None,
                refreshed_at: None,
                refresh: None,
            }),
        });
        if let Ok(literal) = state.host.parse::<IpAddr>() {
            state.lock().allowed = allowset(&[literal]);
            return Ok(Self { state });
        }
        let allowed = state.resolve().await.map_err(|error| {
            error
                .context(format!("iris: resolve H3 dial guard host {}", state.host))
                .context("initialize h3 dial guard")
        })?;
        let now = Instant::now();
        {
            let mut current = state.lock();
            current.allowed = allowed;
            current.expires_at = Some(now + state.options.ttl);
            current.refreshed_at = Some(now);
        }
        Ok(Self { state })
    }

    pub async fn allow(&self, address: IpAddr) -> Result<(), Error> {
        let key = address.to_canonical();
        match State::check_or_refresh(&self.state, key) {
            Decision::Allow => return Ok(()),
            Decision::Wait(mut done) => {
                let _ = done.changed().await;
                let current = self.state.lock();
                if self.state.permits_fresh(&current, key, Instant::now()) {
                    return Ok(());
                }
            }
            Decision::Deny => {}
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

    fn permits_fresh(&self, current: &Allowset, key: IpAddr, now: Instant) -> bool {
        current
            .refreshed_at
            .is_none_or(|at| now.saturating_duration_since(at) < self.options.max_stale)
            && current.allowed.contains(&key)
    }

    async fn resolve(&self) -> Result<HashSet<IpAddr>, Error> {
        let addresses = tokio::time::timeout(
            self.options.resolve_timeout,
            self.resolver.lookup(&self.host),
        )
        .await
        .map_err(|_| Error::from_kind(ErrorKind::DeadlineExceeded))
        .and_then(|lookup| lookup.map_err(Error::foreign))
        .map_err(|error| error.context("resolve host"))?;
        let allowed = allowset(&addresses);
        if allowed.is_empty() {
            return Err(Error::message("DNS returned no IP addresses"));
        }
        Ok(allowed)
    }

    fn check_or_refresh(state: &Arc<Self>, key: IpAddr) -> Decision {
        let mut current = state.lock();
        let now = Instant::now();
        let expired = current.expires_at.is_some_and(|at| now >= at);
        let start = (expired && current.refresh.is_none()).then(|| {
            let (sender, receiver) = watch::channel(());
            current.refresh = Some(receiver);
            sender
        });
        let decision = if state.permits_fresh(&current, key, now) {
            Decision::Allow
        } else if let Some(refresh) = &current.refresh {
            Decision::Wait(refresh.clone())
        } else {
            Decision::Deny
        };
        drop(current);
        if let Some(sender) = start {
            tokio::spawn(Self::run_refresh(Arc::clone(state), sender));
        }
        decision
    }

    fn run_refresh(state: Arc<Self>, sender: watch::Sender<()>) -> impl Future<Output = ()> {
        let mut refresh = DropGuard::new((state, None), move |(state, outcome)| {
            state.finish_refresh(outcome);
            sender.send_replace(());
        });
        async move {
            let (state, outcome) = &mut *refresh;
            match state.resolve().await {
                Ok(allowed) => *outcome = Some(allowed),
                Err(error) => {
                    tracing::warn!(
                        host = %state.host,
                        err = chain_text(&error),
                        "H3 dial guard DNS refresh failed; keeping stale allowset"
                    );
                }
            }
        }
    }

    fn finish_refresh(&self, outcome: Option<HashSet<IpAddr>>) {
        let now = Instant::now();
        let mut current = self.lock();
        match outcome {
            Some(allowed) => {
                current.allowed = allowed;
                current.refreshed_at = Some(now);
                current.expires_at = Some(now + self.options.ttl);
            }
            None => {
                current.expires_at = Some(now + self.options.ttl.min(FAILED_REFRESH_RETRY));
            }
        }
        current.refresh = None;
    }
}

impl DialGuard for BaseUrlDialGuard {
    fn check(&self, ip: CanonicalIp) -> GuardFuture<'_> {
        Box::pin(async move {
            self.allow(ip.as_ip())
                .await
                .map_err(|error| Box::new(error) as GuardError)
        })
    }
}
