use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use relate_common::{Error, PoolableConnection};

use crate::Pool;
use crate::metrics::PoolMetrics;

const DEFAULT_MAX_SIZE: usize = 10;
const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const DEFAULT_MAX_LIFETIME: Duration = Duration::from_secs(30 * 60);
const DEFAULT_HEALTH_CHECK_AFTER: Duration = Duration::from_secs(30);
const DEFAULT_RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct PoolOptions {
    pub(crate) max_size: usize,
    pub(crate) min_idle: usize,
    pub(crate) acquire_timeout: Duration,
    pub(crate) idle_timeout: Option<Duration>,
    pub(crate) max_lifetime: Option<Duration>,
    pub(crate) health_check_after: Duration,
    pub(crate) recovery_timeout: Duration,
    pub(crate) maintenance_interval: Duration,
    pub(crate) metrics: Option<Arc<dyn PoolMetrics>>,
    pub(crate) is_reset_on_checkin: bool,
}

impl fmt::Debug for PoolOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolOptions")
            .field("max_size", &self.max_size)
            .field("min_idle", &self.min_idle)
            .field("acquire_timeout", &self.acquire_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_lifetime", &self.max_lifetime)
            .field("health_check_after", &self.health_check_after)
            .field("recovery_timeout", &self.recovery_timeout)
            .finish_non_exhaustive()
    }
}

pub struct PoolBuilder<C: PoolableConnection> {
    config: C::Config,
    options: PoolOptions,
}

impl<C: PoolableConnection> fmt::Debug for PoolBuilder<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolBuilder")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl<C: PoolableConnection> PoolBuilder<C> {
    pub(crate) fn new(config: C::Config) -> Self {
        Self {
            config,
            options: PoolOptions {
                max_size: DEFAULT_MAX_SIZE,
                min_idle: 0,
                acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
                idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
                max_lifetime: Some(DEFAULT_MAX_LIFETIME),
                health_check_after: DEFAULT_HEALTH_CHECK_AFTER,
                recovery_timeout: DEFAULT_RECOVERY_TIMEOUT,
                maintenance_interval: DEFAULT_MAINTENANCE_INTERVAL,
                metrics: None,
                is_reset_on_checkin: true,
            },
        }
    }

    pub fn max_size(mut self, size: usize) -> Self {
        self.options.max_size = size;
        self
    }

    pub fn min_idle(mut self, count: usize) -> Self {
        self.options.min_idle = count;
        self
    }

    pub fn acquire_timeout(mut self, timeout: Duration) -> Self {
        self.options.acquire_timeout = timeout;
        self
    }

    pub fn idle_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.options.idle_timeout = timeout;
        self
    }

    pub fn max_lifetime(mut self, lifetime: Option<Duration>) -> Self {
        self.options.max_lifetime = lifetime;
        self
    }

    pub fn health_check_after(mut self, idle: Duration) -> Self {
        self.options.health_check_after = idle;
        self
    }

    pub fn recovery_timeout(mut self, timeout: Duration) -> Self {
        self.options.recovery_timeout = timeout;
        self
    }

    pub fn maintenance_interval(mut self, interval: Duration) -> Self {
        self.options.maintenance_interval = interval.max(Duration::from_millis(10));
        self
    }

    pub fn reset_on_checkin(mut self, is_enabled: bool) -> Self {
        self.options.is_reset_on_checkin = is_enabled;
        self
    }

    pub fn metrics(mut self, metrics: Arc<dyn PoolMetrics>) -> Self {
        self.options.metrics = Some(metrics);
        self
    }

    pub fn build(self) -> Result<Pool<C>, Error> {
        if self.options.max_size == 0 {
            return Err(Error::config("pool max_size must be at least 1"));
        }
        if self.options.min_idle > self.options.max_size {
            return Err(Error::config(format!(
                "pool min_idle ({}) cannot exceed max_size ({})",
                self.options.min_idle, self.options.max_size
            )));
        }
        Ok(Pool::from_options(self.config, self.options))
    }
}
