use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use tokio::time::{Instant, advance};

use crate::Client;

#[tokio::test(start_paused = true)]
async fn an_expired_waiter_does_not_accept_a_just_cached_epoch() {
    let client = Client::builder()
        .base_url("http://127.0.0.1")
        .bot_token("test")
        .unrestricted_http1_for_tests()
        .build()
        .expect("client");
    let inner = &client.inner;
    let lock = inner.epoch.loading.lock().await;
    let budget = Duration::from_secs(1);
    let mut waiter = pin!(inner.auth_epoch(Instant::now() + budget));
    let mut context = Context::from_waker(Waker::noop());
    assert!(waiter.as_mut().poll(&mut context).is_pending());
    advance(budget).await;
    let epoch = Arc::from("000102030405060708090a0b0c0d0e0f");
    inner.epoch.store(&epoch);
    drop(lock);
    let error = waiter.await.expect_err("expired while waiting");
    assert!(error.is_deadline_exceeded() && error.is_not_sent() && error.is_retryable());
    assert_eq!(inner.epoch.current(), Some(epoch));
}
