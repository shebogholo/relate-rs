use std::time::Duration;

use relate_common::Error;

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscardReason {
    Closed,
    RecoveryFailed,
    ResetFailed,
    HealthCheckFailed,
    IdleTimeout,
    MaxLifetime,
    Detached,
}

pub trait PoolMetrics: Send + Sync + 'static {
    fn on_acquire(&self, _wait: Duration) {}

    fn on_timeout(&self) {}

    fn on_connect(&self) {}

    fn on_connect_error(&self, _error: &Error) {}

    fn on_recovery(&self, _is_success: bool) {}

    fn on_discard(&self, _reason: DiscardReason) {}
}
