use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use tokio::time::Instant;

use relate_common::{ConnectionState, PoolableConnection};
use tokio::sync::OwnedSemaphorePermit;

use crate::metrics::DiscardReason;
use crate::{Candidate, Idle, Inner};

pub struct PooledConnection<C: PoolableConnection> {
    idle: Option<Idle<C>>,
    inner: Arc<Inner<C>>,
    permit: Option<OwnedSemaphorePermit>,
}

impl<C: PoolableConnection> PooledConnection<C> {
    pub(crate) fn new(idle: Idle<C>, inner: Arc<Inner<C>>, permit: OwnedSemaphorePermit) -> Self {
        Self {
            idle: Some(idle),
            inner,
            permit: Some(permit),
        }
    }

    pub fn detach(mut self) -> Option<C> {
        let idle = self.idle.take()?;
        let mut slots = self.inner.lock();
        slots.size = slots.size.saturating_sub(1);
        drop(slots);
        self.inner
            .metrics(|m| m.on_discard(DiscardReason::Detached));
        Some(idle.connection)
    }

    pub fn age(&self) -> std::time::Duration {
        self.idle
            .as_ref()
            .map(|idle| idle.created_at.elapsed())
            .unwrap_or_default()
    }

    fn connection(&self) -> &C {
        match &self.idle {
            Some(idle) => &idle.connection,
            None => unreachable_connection(),
        }
    }

    fn connection_mut(&mut self) -> &mut C {
        match &mut self.idle {
            Some(idle) => &mut idle.connection,
            None => unreachable_connection(),
        }
    }
}

#[allow(clippy::panic)]
fn unreachable_connection() -> ! {
    panic!("PooledConnection used after its connection was released; this is a bug in relate-pool")
}

impl<C: PoolableConnection> Deref for PooledConnection<C> {
    type Target = C;

    fn deref(&self) -> &C {
        self.connection()
    }
}

impl<C: PoolableConnection> DerefMut for PooledConnection<C> {
    fn deref_mut(&mut self) -> &mut C {
        self.connection_mut()
    }
}

impl<C: PoolableConnection> fmt::Debug for PooledConnection<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PooledConnection")
            .field(
                "state",
                &self.idle.as_ref().map(|idle| idle.connection.state()),
            )
            .finish_non_exhaustive()
    }
}

impl<C: PoolableConnection> Drop for PooledConnection<C> {
    fn drop(&mut self) {
        let Some(mut idle) = self.idle.take() else {
            return;
        };
        let permit = self.permit.take();
        let inner = self.inner.clone();
        if let Some(reason) = inner.expiry(&idle) {
            inner.discard(idle.connection, reason);
            return;
        }
        match idle.connection.state() {
            ConnectionState::Ready
                if !idle.connection.is_in_transaction() && !inner.options.is_reset_on_checkin =>
            {
                idle.idle_since = Instant::now();
                inner.return_idle(idle);
            }
            ConnectionState::Ready | ConnectionState::NeedsRecovery => {
                reset_in_background(inner, idle, permit)
            }
            _ => inner.discard(idle.connection, DiscardReason::Closed),
        }
    }
}

fn reset_in_background<C: PoolableConnection>(
    inner: Arc<Inner<C>>,
    idle: Idle<C>,
    permit: Option<OwnedSemaphorePermit>,
) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        inner.discard(idle.connection, DiscardReason::ResetFailed);
        return;
    };
    let mut candidate = Candidate::new(idle, inner.clone());
    handle.spawn(async move {
        let limit = inner.options.recovery_timeout;
        let outcome = tokio::time::timeout(limit, candidate.connection_mut().reset()).await;
        let is_success = matches!(outcome, Ok(Ok(()))) && candidate.connection_mut().state() == ConnectionState::Ready;
        inner.metrics(|m| m.on_recovery(is_success));
        if is_success {
            let mut idle = candidate.keep();
            idle.idle_since = Instant::now();
            inner.return_idle(idle);
        } else {
            tracing::debug!(target: "relate::pool", "connection reset on checkin failed; discarding it");
            inner.metrics(|m| m.on_discard(DiscardReason::ResetFailed));
            drop(candidate);
        }
        drop(permit);
    });
}
