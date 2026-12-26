use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::pending;
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iris_h3::CanonicalIp;
use tokio::sync::Notify;
use tokio::task::{JoinSet, yield_now};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Metadata, span};

use super::{BaseUrlDialGuard, DialGuardOptions, Lookup, Resolve};
use crate::error::{Error, chain_text};
use crate::transport::DialGuard;

const TTL: Duration = Duration::from_secs(60);
const BASE: &str = "https://iris.test:31001";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ip(last: u8) -> IpAddr {
    IpAddr::from([192, 0, 2, last])
}

enum Answer {
    Ips(Vec<IpAddr>),
    Fail(&'static str),
    Panic,
    Gated(Vec<IpAddr>, Arc<Notify>),
    Hang,
}

#[derive(Default)]
struct Script {
    answers: Mutex<VecDeque<Answer>>,
    calls: AtomicUsize,
}

impl Script {
    fn new(answers: impl IntoIterator<Item = Answer>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.into_iter().collect()),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn reach(&self, calls: usize) {
        for _ in 0..100 {
            if self.calls() >= calls {
                break;
            }
            yield_now().await;
        }
        assert_eq!(self.calls(), calls);
    }
}

impl Resolve for Script {
    fn lookup<'a>(&'a self, _: &'a str) -> Lookup<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let answer = lock(&self.answers).pop_front().expect("scripted answer");
        Box::pin(async move {
            match answer {
                Answer::Ips(addresses) => Ok(addresses),
                Answer::Fail(message) => Err(io::Error::other(message)),
                Answer::Panic => panic!("resolver panic"),
                Answer::Gated(addresses, gate) => {
                    gate.notified().await;
                    Ok(addresses)
                }
                Answer::Hang => pending().await,
            }
        })
    }
}

async fn guard_with(
    base: &str,
    script: &Arc<Script>,
    options: DialGuardOptions,
) -> Result<BaseUrlDialGuard, Error> {
    let resolver: Arc<dyn Resolve> = script.clone();
    BaseUrlDialGuard::with_resolver(base, options, resolver).await
}

async fn guard(script: &Arc<Script>) -> BaseUrlDialGuard {
    guard_with(BASE, script, DialGuardOptions::default())
        .await
        .expect("guard")
}

async fn expire() {
    tokio::time::advance(TTL).await;
}

#[tokio::test]
async fn literal_ip_hosts_skip_the_resolver() {
    let cases = [
        ("https://192.0.2.10:31001", "192.0.2.10", "192.0.2.11"),
        (
            "https://[2001:db8::10]:31001",
            "2001:db8::10",
            "2001:db8::11",
        ),
    ];
    for (base, allowed, denied) in cases {
        let script = Script::new([]);
        let guard = guard_with(base, &script, DialGuardOptions::default())
            .await
            .expect("guard");
        guard
            .allow(allowed.parse().expect("ip"))
            .await
            .expect("allowed");
        let error = guard
            .allow(denied.parse().expect("ip"))
            .await
            .expect_err("denied");
        assert!(chain_text(&error).contains(allowed), "{error}");
        assert_eq!(script.calls(), 0);
    }
    let public = BaseUrlDialGuard::new("https://192.0.2.90:31001", DialGuardOptions::default())
        .await
        .expect("guard");
    public
        .check(CanonicalIp::try_new(ip(90)).expect("canonical"))
        .await
        .expect("allowed through the trait");
}

#[tokio::test(start_paused = true)]
async fn refresh_keeps_the_stale_allowset_until_it_is_replaced() {
    let gate = Arc::new(Notify::new());
    let script = Script::new([
        Answer::Ips(vec![ip(20)]),
        Answer::Gated(vec![ip(21)], Arc::clone(&gate)),
    ]);
    let guard = guard(&script).await;
    expire().await;
    guard.allow(ip(20)).await.expect("stale IP");
    script.reach(2).await;
    guard.allow(ip(20)).await.expect("stale IP during refresh");
    gate.notify_one();
    guard.allow(ip(21)).await.expect("new IP");
    guard.allow(ip(20)).await.expect_err("retired IP");
    assert_eq!(script.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn stale_requests_do_not_wait_for_a_shared_refresh() {
    let gate = Arc::new(Notify::new());
    let script = Script::new([
        Answer::Ips(vec![ip(30)]),
        Answer::Gated(vec![ip(31)], Arc::clone(&gate)),
    ]);
    let guard = guard(&script).await;
    expire().await;
    let mut checks = JoinSet::new();
    for _ in 0..16 {
        let guard = guard.clone();
        checks.spawn(async move { guard.allow(ip(30)).await });
    }
    let results = tokio::time::timeout(Duration::from_secs(1), checks.join_all())
        .await
        .expect("stale checks never wait");
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(script.calls(), 2);
    gate.notify_one();
    guard.allow(ip(31)).await.expect("new IP");
}

#[test]
fn runtime_shutdown_releases_a_refresh_before_and_during_lookup() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("runtime")
    };
    for started in [false, true] {
        let mut answers = vec![Answer::Ips(vec![ip(32)])];
        if started {
            answers.push(Answer::Hang);
        }
        answers.push(Answer::Ips(vec![ip(33)]));
        let script = Script::new(answers);
        let first = runtime();
        let guard = first.block_on(async {
            let guard = guard(&script).await;
            expire().await;
            guard.allow(ip(32)).await.expect("stale IP");
            if started {
                script.reach(2).await;
            }
            guard
        });
        drop(first);
        let previous = 1 + usize::from(started);
        assert_eq!(script.calls(), previous);
        runtime().block_on(async {
            tokio::time::advance(Duration::from_mins(6)).await;
            guard.allow(ip(33)).await.expect("refreshed on new runtime");
            guard.allow(ip(32)).await.expect_err("retired IP");
        });
        assert_eq!(script.calls(), previous + 1);
    }
}

#[tokio::test(start_paused = true)]
async fn refresh_panic_keeps_serving_and_recovers_next_ttl() {
    let script = Script::new([
        Answer::Ips(vec![ip(35)]),
        Answer::Panic,
        Answer::Ips(vec![ip(36)]),
    ]);
    let guard = guard(&script).await;
    expire().await;
    guard.allow(ip(35)).await.expect("stale IP");
    script.reach(2).await;
    yield_now().await;
    guard.allow(ip(35)).await.expect("stale IP after panic");
    guard
        .allow(ip(36))
        .await
        .expect_err("no retry before the next TTL");
    assert_eq!(script.calls(), 2);
    expire().await;
    guard.allow(ip(36)).await.expect("recovered");
    assert_eq!(script.calls(), 3);
}

#[derive(Default)]
struct Fields(BTreeMap<String, String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

type Records = Arc<Mutex<Vec<(Level, BTreeMap<String, String>)>>>;

struct Capture(Records);

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        lock(&self.0).push((*event.metadata().level(), fields.0));
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

fn capture_events() -> (Records, tracing::subscriber::DefaultGuard) {
    let records = Records::default();
    let guard = tracing::subscriber::set_default(Capture(Arc::clone(&records)));
    (records, guard)
}

#[tokio::test(start_paused = true)]
async fn refresh_failure_keeps_the_stale_allowset_and_warns() {
    let (records, _subscriber) = capture_events();
    let script = Script::new([
        Answer::Ips(vec![ip(40)]),
        Answer::Fail("temporary DNS failure"),
    ]);
    let guard = guard(&script).await;
    expire().await;
    guard.allow(ip(40)).await.expect("stale IP");
    script.reach(2).await;
    yield_now().await;
    guard.allow(ip(40)).await.expect("stale IP after failure");
    guard.allow(ip(41)).await.expect_err("unknown IP");
    assert_eq!(script.calls(), 2);
    let records = lock(&records);
    let (level, fields) = records.last().expect("warning");
    assert_eq!(*level, Level::WARN);
    assert_eq!(fields.get("host").map(String::as_str), Some("iris.test"));
    assert!(
        fields
            .get("err")
            .is_some_and(|error| error.contains("temporary DNS failure")),
        "{fields:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn dropped_caller_does_not_cancel_the_refresh() {
    let gate = Arc::new(Notify::new());
    let script = Script::new([
        Answer::Ips(vec![ip(20)]),
        Answer::Gated(vec![ip(21)], Arc::clone(&gate)),
    ]);
    let guard = guard(&script).await;
    expire().await;
    let abandoned = tokio::time::timeout(Duration::from_millis(1), guard.allow(ip(21))).await;
    assert!(abandoned.is_err());
    gate.notify_one();
    guard
        .allow(ip(21))
        .await
        .expect("refresh finished without its caller");
    assert_eq!(script.calls(), 2);
}

#[tokio::test]
async fn invalid_base_urls_are_rejected() {
    for base in [
        "://bad",
        "/relative/path",
        "https:///missing-host",
        "http://iris.test",
        "https://user:secret@iris.test",
        "https://iris.test?target=other",
        "https://iris.test#fragment",
    ] {
        let script = Script::new([Answer::Ips(vec![ip(1)])]);
        let error = guard_with(base, &script, DialGuardOptions::default())
            .await
            .expect_err(base);
        assert!(!chain_text(&error).contains("secret"), "{error}");
        assert_eq!(script.calls(), 0, "{base}");
    }
}

#[tokio::test]
async fn zero_durations_and_max_stale_below_ttl_are_rejected() {
    let invalid = [
        DialGuardOptions::new().with_ttl(Duration::ZERO),
        DialGuardOptions::new().with_max_stale(Duration::ZERO),
        DialGuardOptions::new().with_resolve_timeout(Duration::ZERO),
        DialGuardOptions::new()
            .with_ttl(Duration::from_secs(60))
            .with_max_stale(Duration::from_secs(30)),
    ];
    for options in invalid {
        let script = Script::new([Answer::Ips(vec![ip(1)])]);
        let error = guard_with(BASE, &script, options)
            .await
            .expect_err("invalid options");
        assert_eq!(script.calls(), 0, "{error}");
    }
}

#[tokio::test]
async fn unbounded_durations_do_not_overflow_the_clock() {
    let script = Script::new([Answer::Ips(vec![ip(40)])]);
    let options = DialGuardOptions::new()
        .with_ttl(Duration::MAX)
        .with_max_stale(Duration::MAX)
        .with_resolve_timeout(Duration::MAX);
    let guard = guard_with(BASE, &script, options).await.expect("guard");
    guard.allow(ip(40)).await.expect("allowed");
    guard.allow(ip(41)).await.expect_err("denied");
}

#[tokio::test(start_paused = true)]
async fn initial_resolve_is_bounded_by_the_resolve_timeout() {
    let script = Script::new([Answer::Hang]);
    let options = DialGuardOptions::new().with_resolve_timeout(Duration::from_millis(1));
    let error = guard_with(BASE, &script, options)
        .await
        .expect_err("timeout");
    assert!(error.is_deadline_exceeded(), "{error}");
    assert!(chain_text(&error).contains("iris.test"), "{error}");
}

#[tokio::test]
async fn initial_resolve_failure_is_reported() {
    let script = Script::new([Answer::Fail("initial DNS failure")]);
    let error = guard_with(BASE, &script, DialGuardOptions::default())
        .await
        .expect_err("failure");
    let message = chain_text(&error);
    assert!(
        message.contains("initial DNS failure") && message.contains("iris.test"),
        "{message}"
    );
    let empty = Script::new([Answer::Ips(Vec::new())]);
    let error = guard_with(BASE, &empty, DialGuardOptions::default())
        .await
        .expect_err("empty");
    assert!(chain_text(&error).contains("no IP addresses"), "{error}");
}

#[tokio::test(start_paused = true)]
async fn a_failed_refresh_is_retried_after_a_short_delay() {
    let (_records, _subscriber) = capture_events();
    let script = Script::new([
        Answer::Ips(vec![ip(42)]),
        Answer::Fail("temporary DNS failure"),
        Answer::Ips(vec![ip(43)]),
    ]);
    let guard = guard(&script).await;
    expire().await;
    guard.allow(ip(42)).await.expect("stale IP");
    script.reach(2).await;
    yield_now().await;
    guard
        .allow(ip(43))
        .await
        .expect_err("denied inside the retry delay");
    assert_eq!(script.calls(), 2);
    tokio::time::advance(Duration::from_secs(5)).await;
    guard
        .allow(ip(43))
        .await
        .expect("refreshed after the delay");
    assert_eq!(script.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn max_stale_bounds_how_long_stale_allowset_can_be_served() {
    let (_records, _subscriber) = capture_events();
    let script = Script::new([
        Answer::Ips(vec![ip(50)]),
        Answer::Fail("dns down 1"),
        Answer::Fail("dns down 2"),
        Answer::Ips(vec![ip(50)]),
    ]);
    let options = DialGuardOptions::new()
        .with_ttl(Duration::from_secs(10))
        .with_max_stale(Duration::from_secs(20));
    let guard = guard_with(BASE, &script, options).await.expect("guard");
    tokio::time::advance(Duration::from_secs(10)).await;
    guard.allow(ip(50)).await.expect("stale inside max_stale");
    script.reach(2).await;
    yield_now().await;
    tokio::time::advance(Duration::from_secs(10)).await;
    guard
        .allow(ip(50))
        .await
        .expect_err("stale denied at max_stale");
    assert_eq!(script.calls(), 3);
    tokio::time::advance(Duration::from_secs(5)).await;
    guard.allow(ip(50)).await.expect("recovered");
    assert_eq!(script.calls(), 4);
}

#[tokio::test(start_paused = true)]
async fn expired_denial_refreshes_synchronously() {
    let script = Script::new([Answer::Ips(vec![ip(90)]), Answer::Ips(vec![ip(91)])]);
    let guard = guard(&script).await;
    expire().await;
    guard.allow(ip(91)).await.expect("rotated IP");
    assert_eq!(script.calls(), 2);
    guard.allow(ip(90)).await.expect_err("retired IP");
    assert_eq!(script.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn synchronous_refresh_is_single_flight() {
    let gate = Arc::new(Notify::new());
    let script = Script::new([
        Answer::Ips(vec![ip(95)]),
        Answer::Gated(vec![ip(96)], Arc::clone(&gate)),
    ]);
    let guard = guard(&script).await;
    expire().await;
    let mut checks = JoinSet::new();
    for _ in 0..16 {
        let guard = guard.clone();
        checks.spawn(async move { guard.allow(ip(96)).await });
    }
    script.reach(2).await;
    gate.notify_one();
    let results = checks.join_all().await;
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(script.calls(), 2);
}
