#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        non_snake_case,
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]
#![doc = include_str!("../README.md")]

mod metrics;
mod options;
mod pooled;

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use tokio::time::Instant;

use relate_common::{ConnectionState, Error, ErrorKind, PoolableConnection};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub use metrics::{DiscardReason, PoolMetrics};
pub use options::PoolBuilder;
use options::PoolOptions;
pub use pooled::PooledConnection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolStatus {
    pub size: usize,
    pub idle: usize,
    pub in_use: usize,
    pub waiting: usize,
    pub max_size: usize,
}

pub(crate) struct Idle<C> {
    pub(crate) connection: C,
    pub(crate) created_at: Instant,
    pub(crate) idle_since: Instant,
    pub(crate) expires_at: Option<Instant>,
}

pub(crate) struct Slots<C> {
    pub(crate) idle: VecDeque<Idle<C>>,
    pub(crate) size: usize,
}

pub(crate) struct Inner<C: PoolableConnection> {
    pub(crate) config: C::Config,
    pub(crate) options: PoolOptions,
    pub(crate) slots: Mutex<Slots<C>>,
    pub(crate) permits: Arc<Semaphore>,
    pub(crate) waiting: AtomicUsize,
    pub(crate) is_closed: AtomicBool,
    pub(crate) jitter_seed: AtomicUsize,
}

pub struct Pool<C: PoolableConnection> {
    inner: Arc<Inner<C>>,
}

impl<C: PoolableConnection> Clone for Pool<C> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<C: PoolableConnection> fmt::Debug for Pool<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl<C: PoolableConnection> Pool<C> {
    pub fn builder(config: C::Config) -> PoolBuilder<C> {
        PoolBuilder::new(config)
    }

    pub(crate) fn from_options(config: C::Config, options: PoolOptions) -> Self {
        let inner = Arc::new(Inner {
            permits: Arc::new(Semaphore::new(options.max_size)),
            slots: Mutex::new(Slots {
                idle: VecDeque::with_capacity(options.max_size),
                size: 0,
            }),
            config,
            options,
            waiting: AtomicUsize::new(0),
            is_closed: AtomicBool::new(false),
            jitter_seed: AtomicUsize::new(seed()),
        });
        spawn_maintenance(Arc::downgrade(&inner));
        Self { inner }
    }

    pub fn status(&self) -> PoolStatus {
        let slots = self.inner.lock();
        let idle = slots.idle.len();
        PoolStatus {
            size: slots.size,
            idle,
            in_use: slots.size.saturating_sub(idle),
            waiting: self.inner.waiting.load(Ordering::Relaxed),
            max_size: self.inner.options.max_size,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.is_closed.load(Ordering::Acquire)
    }

    pub async fn acquire(&self) -> Result<PooledConnection<C>, Error> {
        let started = Instant::now();
        let deadline = started + self.inner.options.acquire_timeout;
        let result = match self.wait_for_permit().await {
            Ok(permit) => self.checkout(permit, deadline).await,
            Err(error) => Err(error),
        };
        match &result {
            Ok(_) => self.inner.metrics(|m| m.on_acquire(started.elapsed())),
            Err(error) if error.kind() == ErrorKind::PoolTimedOut => {
                self.inner.metrics(|m| m.on_timeout())
            }
            Err(_) => {}
        }
        result
    }

    async fn wait_for_permit(&self) -> Result<OwnedSemaphorePermit, Error> {
        self.inner.ensure_open()?;
        let _waiting = WaitingGuard::enter(&self.inner.waiting);
        let limit = self.inner.options.acquire_timeout;
        let outcome = tokio::time::timeout(limit, self.inner.permits.clone().acquire_owned()).await;
        match outcome {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(_)) => Err(pool_closed()),
            Err(_) => Err(Error::new(
                ErrorKind::PoolTimedOut,
                format!(
                    "no connection became available within {limit:?} (pool size {}); raise max_size or acquire_timeout, or return connections sooner",
                    self.inner.options.max_size
                ),
            )
            .with_reached_server(false)),
        }
    }

    async fn checkout(
        &self,
        permit: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<PooledConnection<C>, Error> {
        loop {
            self.inner.ensure_open()?;
            let candidate = self.inner.lock().idle.pop_back();
            let Some(idle) = candidate else {
                return self.open_new(permit, deadline).await;
            };
            if let Some(reason) = self.inner.expiry(&idle) {
                self.inner.discard(idle.connection, reason);
                continue;
            }
            match self.make_ready(idle, deadline).await {
                Ok(idle) => return Ok(PooledConnection::new(idle, self.inner.clone(), permit)),
                Err(reason) => self.inner.metrics(|m| m.on_discard(reason)),
            }
        }
    }

    async fn make_ready(&self, idle: Idle<C>, deadline: Instant) -> Result<Idle<C>, DiscardReason> {
        let mut candidate = Candidate::new(idle, self.inner.clone());
        let connection = candidate.connection_mut();
        match connection.state() {
            ConnectionState::Ready => {}
            ConnectionState::NeedsRecovery => {
                let recovered = self.inner.bounded(deadline, connection.recover()).await;
                self.inner.metrics(|m| m.on_recovery(recovered.is_ok()));
                if let Err(error) = recovered {
                    tracing::debug!(target: "relate::pool", error = %error, "discarding connection that failed recovery");
                    return Err(DiscardReason::RecoveryFailed);
                }
            }
            _ => return Err(DiscardReason::Closed),
        }
        if candidate.idle_for() >= self.inner.options.health_check_after {
            let pinged = self
                .inner
                .bounded(deadline, candidate.connection_mut().ping())
                .await;
            if let Err(error) = pinged {
                tracing::debug!(target: "relate::pool", error = %error, "discarding connection that failed its health check");
                return Err(DiscardReason::HealthCheckFailed);
            }
        }
        Ok(candidate.keep())
    }

    async fn open_new(
        &self,
        permit: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<PooledConnection<C>, Error> {
        let idle = self.inner.open(deadline).await?;
        Ok(PooledConnection::new(idle, self.inner.clone(), permit))
    }

    pub async fn close(&self) {
        if self.inner.is_closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.inner.permits.close();
        let drained: Vec<Idle<C>> = self.inner.lock().idle.drain(..).collect();
        for idle in drained {
            self.inner.lock().size -= 1;
            idle.connection.close().await;
        }
        tracing::debug!(target: "relate::pool", "pool closed");
    }
}

impl<C: PoolableConnection> Inner<C> {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Slots<C>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn metrics(&self, call: impl FnOnce(&dyn PoolMetrics)) {
        if let Some(metrics) = &self.options.metrics {
            call(metrics.as_ref());
        }
    }

    fn ensure_open(&self) -> Result<(), Error> {
        if self.is_closed.load(Ordering::Acquire) {
            return Err(pool_closed());
        }
        Ok(())
    }

    pub(crate) fn expiry(&self, idle: &Idle<C>) -> Option<DiscardReason> {
        let now = Instant::now();
        if idle.expires_at.is_some_and(|at| now >= at) {
            return Some(DiscardReason::MaxLifetime);
        }
        if self
            .options
            .idle_timeout
            .is_some_and(|limit| now.duration_since(idle.idle_since) >= limit)
        {
            return Some(DiscardReason::IdleTimeout);
        }
        None
    }

    pub(crate) fn forget(&self, connection: C) {
        {
            let mut slots = self.lock();
            slots.size = slots.size.saturating_sub(1);
        }
        close_in_background(connection);
    }

    pub(crate) fn discard(&self, connection: C, reason: DiscardReason) {
        tracing::debug!(target: "relate::pool", reason = ?reason, "discarding connection");
        self.metrics(|m| m.on_discard(reason));
        self.forget(connection);
    }

    async fn bounded<T>(
        &self,
        deadline: Instant,
        work: impl std::future::Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let limit = deadline
            .saturating_duration_since(Instant::now())
            .min(self.options.recovery_timeout);
        tokio::time::timeout(limit, work).await.map_err(|_| {
            Error::new(
                ErrorKind::Timeout,
                format!("pool operation did not finish within {limit:?}"),
            )
        })?
    }

    async fn open(&self, deadline: Instant) -> Result<Idle<C>, Error> {
        let reservation = SizeReservation::new(self);
        let limit = deadline.saturating_duration_since(Instant::now());
        let outcome = tokio::time::timeout(limit, C::connect(&self.config)).await;
        let result = match outcome {
            Ok(result) => result,
            Err(_) => Err(Error::new(
                ErrorKind::PoolTimedOut,
                format!("opening a new connection did not finish within the acquire timeout ({limit:?} left)"),
            )
            .with_reached_server(false)),
        };
        match result {
            Ok(connection) => {
                reservation.keep();
                self.metrics(|m| m.on_connect());
                let now = Instant::now();
                Ok(Idle {
                    connection,
                    created_at: now,
                    idle_since: now,
                    expires_at: self.lifetime_deadline(now),
                })
            }
            Err(error) => {
                drop(reservation);
                self.metrics(|m| m.on_connect_error(&error));
                Err(error)
            }
        }
    }

    fn lifetime_deadline(&self, now: Instant) -> Option<Instant> {
        let lifetime = self.options.max_lifetime?;
        let spread = lifetime.as_millis() as u64 / JITTER_FRACTION;
        let jitter = if spread == 0 {
            0
        } else {
            self.next_random() % spread
        };
        Some(now + lifetime - Duration::from_millis(jitter))
    }

    fn next_random(&self) -> u64 {
        let mut x = self.jitter_seed.load(Ordering::Relaxed) as u64 | 1;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.jitter_seed.store(x as usize, Ordering::Relaxed);
        x
    }

    pub(crate) fn return_idle(&self, idle: Idle<C>) {
        if self.is_closed.load(Ordering::Acquire) {
            self.forget(idle.connection);
            return;
        }
        self.lock().idle.push_back(idle);
    }

    async fn fill_min_idle(self: &Arc<Self>) {
        loop {
            let needs_more = {
                let slots = self.lock();
                slots.size < self.options.min_idle && slots.size < self.options.max_size
            };
            if !needs_more || self.is_closed.load(Ordering::Acquire) {
                return;
            }
            let Ok(permit) = self.permits.clone().try_acquire_owned() else {
                return;
            };
            let deadline = Instant::now() + self.options.acquire_timeout;
            match self.open(deadline).await {
                Ok(idle) => self.return_idle(idle),
                Err(error) => {
                    tracing::warn!(target: "relate::pool", error = %error, "could not open a connection to keep min_idle");
                    drop(permit);
                    return;
                }
            }
            drop(permit);
        }
    }

    fn reap_idle(&self) {
        let expired: Vec<(Idle<C>, DiscardReason)> = {
            let mut slots = self.lock();
            let (keep, expired): (VecDeque<_>, VecDeque<_>) = slots
                .idle
                .drain(..)
                .partition(|idle| self.expiry(idle).is_none());
            slots.idle = keep;
            expired
                .into_iter()
                .map(|idle| {
                    let reason = self.expiry(&idle).unwrap_or(DiscardReason::IdleTimeout);
                    (idle, reason)
                })
                .collect()
        };
        for (idle, reason) in expired {
            self.discard(idle.connection, reason);
        }
    }
}

const JITTER_FRACTION: u64 = 10;

struct SizeReservation<'a, C: PoolableConnection> {
    inner: &'a Inner<C>,
    is_kept: bool,
}

impl<'a, C: PoolableConnection> SizeReservation<'a, C> {
    fn new(inner: &'a Inner<C>) -> Self {
        inner.lock().size += 1;
        Self {
            inner,
            is_kept: false,
        }
    }

    fn keep(mut self) {
        self.is_kept = true;
    }
}

impl<C: PoolableConnection> Drop for SizeReservation<'_, C> {
    fn drop(&mut self) {
        if !self.is_kept {
            let mut slots = self.inner.lock();
            slots.size = slots.size.saturating_sub(1);
        }
    }
}

pub(crate) struct Candidate<C: PoolableConnection> {
    idle: Option<Idle<C>>,
    inner: Arc<Inner<C>>,
}

impl<C: PoolableConnection> Candidate<C> {
    pub(crate) fn new(idle: Idle<C>, inner: Arc<Inner<C>>) -> Self {
        Self {
            idle: Some(idle),
            inner,
        }
    }

    pub(crate) fn connection_mut(&mut self) -> &mut C {
        match &mut self.idle {
            Some(idle) => &mut idle.connection,
            None => candidate_released(),
        }
    }

    fn idle_for(&self) -> Duration {
        self.idle
            .as_ref()
            .map(|idle| idle.idle_since.elapsed())
            .unwrap_or_default()
    }

    pub(crate) fn keep(mut self) -> Idle<C> {
        match self.idle.take() {
            Some(idle) => idle,
            None => candidate_released(),
        }
    }
}

#[allow(clippy::panic)]
fn candidate_released() -> ! {
    panic!("checkout candidate used after release; this is a bug in relate-pool")
}

impl<C: PoolableConnection> Drop for Candidate<C> {
    fn drop(&mut self) {
        if let Some(idle) = self.idle.take() {
            self.inner.forget(idle.connection);
        }
    }
}

struct WaitingGuard<'a>(&'a AtomicUsize);

impl<'a> WaitingGuard<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for WaitingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn seed() -> usize {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos() as usize ^ elapsed.as_secs() as usize)
        .unwrap_or(0x9E37_79B9)
}

fn pool_closed() -> Error {
    Error::new(ErrorKind::PoolClosed, "the pool is closed").with_reached_server(false)
}

pub(crate) fn close_in_background<C: PoolableConnection>(connection: C) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(connection.close());
        }
        Err(_) => drop(connection),
    }
}

fn spawn_maintenance<C: PoolableConnection>(inner: Weak<Inner<C>>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::debug!(target: "relate::pool", "no Tokio runtime at pool creation; min_idle and idle reaping run only on use");
        return;
    };
    handle.spawn(async move {
        loop {
            let Some(pool) = inner.upgrade() else { return };
            if pool.is_closed.load(Ordering::Acquire) {
                return;
            }
            let interval = pool.options.maintenance_interval;
            pool.reap_idle();
            pool.fill_min_idle().await;
            drop(pool);
            tokio::time::sleep(interval).await;
        }
    });
}
