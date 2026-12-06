use std::mem::DropGuard;
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, watch};

#[derive(Default)]
struct State {
    closed: bool,
    active: usize,
}

pub(super) struct Lifecycle {
    state: Mutex<State>,
    idle: Notify,
    shutdown: watch::Sender<bool>,
}

pub(super) type Slot<'a> = DropGuard<&'a Lifecycle, fn(&Lifecycle)>;

impl Lifecycle {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::default(),
            idle: Notify::new(),
            shutdown: watch::Sender::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn enter(&self) -> Option<Slot<'_>> {
        let mut state = self.state();
        if state.closed {
            return None;
        }
        state.active += 1;
        drop(state);
        Some(DropGuard::new(self, Self::leave))
    }

    fn leave(&self) {
        let mut state = self.state();
        state.active -= 1;
        if state.active == 0 {
            self.idle.notify_waiters();
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state().closed
    }

    fn active(&self) -> usize {
        self.state().active
    }

    async fn drained(&self) {
        loop {
            let mut notified = pin!(self.idle.notified());
            notified.as_mut().enable();
            if self.active() == 0 {
                return;
            }
            notified.await;
        }
    }

    pub(super) async fn cancelled(&self) {
        let mut receiver = self.shutdown.subscribe();
        let _ = receiver.wait_for(|stopped| *stopped).await;
    }

    pub(super) async fn close(&self) {
        self.state().closed = true;
        self.drained().await;
        self.shutdown.send_replace(true);
    }

    pub(super) async fn close_within(&self, grace: Duration) -> bool {
        self.state().closed = true;
        let drained = tokio::time::timeout(grace, self.drained()).await.is_ok();
        self.shutdown.send_replace(true);
        drained || self.active() == 0
    }
}
