#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use relate_common::{ConnectionState, Error, ErrorKind, PoolableConnection};
use relate_pool::{DiscardReason, Pool, PoolMetrics};

#[derive(Debug, Default)]
struct Counters {
    connects: AtomicUsize,
    pings: AtomicUsize,
    resets: AtomicUsize,
    recovers: AtomicUsize,
    closes: AtomicUsize,
    fail_connect: AtomicUsize,
    fail_reset: AtomicUsize,
    connect_delay_ms: AtomicUsize,
    recover_delay_ms: AtomicUsize,
    ping_delay_ms: AtomicUsize,
    degrade_idle: AtomicUsize,
}

async fn pause(ms: &AtomicUsize) {
    let delay = ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }
}

#[derive(Debug, Clone, Default)]
struct FakeConfig {
    counters: Arc<Counters>,
}

#[derive(Debug)]
struct Fake {
    id: usize,
    state: ConnectionState,
    in_transaction: bool,
    counters: Arc<Counters>,
}

impl PoolableConnection for Fake {
    type Config = FakeConfig;

    async fn connect(config: &FakeConfig) -> Result<Self, Error> {
        pause(&config.counters.connect_delay_ms).await;
        if config.counters.fail_connect.load(Ordering::SeqCst) > 0 {
            return Err(Error::new(ErrorKind::Connect, "refused").with_reached_server(false));
        }
        let id = config.counters.connects.fetch_add(1, Ordering::SeqCst);
        Ok(Self {
            id,
            state: ConnectionState::Ready,
            in_transaction: false,
            counters: config.counters.clone(),
        })
    }

    fn state(&self) -> ConnectionState {
        if self.state == ConnectionState::Ready
            && self.counters.degrade_idle.load(Ordering::SeqCst) > 0
        {
            return ConnectionState::NeedsRecovery;
        }
        self.state
    }

    fn is_in_transaction(&self) -> bool {
        self.in_transaction
    }

    async fn recover(&mut self) -> Result<(), Error> {
        self.counters.recovers.fetch_add(1, Ordering::SeqCst);
        pause(&self.counters.recover_delay_ms).await;
        self.counters.degrade_idle.store(0, Ordering::SeqCst);
        self.state = ConnectionState::Ready;
        Ok(())
    }

    async fn ping(&mut self) -> Result<(), Error> {
        self.counters.pings.fetch_add(1, Ordering::SeqCst);
        pause(&self.counters.ping_delay_ms).await;
        Ok(())
    }

    async fn reset(&mut self) -> Result<(), Error> {
        self.counters.resets.fetch_add(1, Ordering::SeqCst);
        if self.counters.fail_reset.load(Ordering::SeqCst) > 0 {
            self.state = ConnectionState::Closed;
            return Err(Error::new(ErrorKind::ConnectionLost, "reset failed"));
        }
        self.state = ConnectionState::Ready;
        self.in_transaction = false;
        Ok(())
    }

    async fn close(self) {
        self.counters.closes.fetch_add(1, Ordering::SeqCst);
    }
}

fn pool(max_size: usize) -> (Pool<Fake>, Arc<Counters>) {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .max_size(max_size)
        .acquire_timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    (pool, counters)
}

async fn give_back(conn: relate_pool::PooledConnection<Fake>) {
    drop(conn);
    settle().await;
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn should_reuseConnection_when_returnedReady() {
    let (pool, counters) = pool(2);

    let first_conn = pool.acquire().await.unwrap();
    let first = first_conn.id;
    give_back(first_conn).await;
    let second_conn = pool.acquire().await.unwrap();
    let second = second_conn.id;
    give_back(second_conn).await;

    assert_eq!(first, second);
    assert_eq!(counters.connects.load(Ordering::SeqCst), 1);
    assert_eq!(pool.status().idle, 1);
}

#[tokio::test(start_paused = true)]
async fn should_timeOut_when_poolExhausted() {
    let (pool, _) = pool(1);
    let _held = pool.acquire().await.unwrap();

    let error = pool.acquire().await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::PoolTimedOut);
    assert!(error.is_retryable());
}

#[tokio::test(start_paused = true)]
async fn should_serveWaitersInOrder_when_connectionsReturned() {
    let (pool, _) = pool(1);
    let held = pool.acquire().await.unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut waiters = Vec::new();
    for index in 0..5 {
        let pool = pool.clone();
        let order = order.clone();
        waiters.push(tokio::spawn(async move {
            let conn = pool.acquire().await.unwrap();
            order.lock().unwrap().push(index);
            tokio::time::sleep(Duration::from_millis(1)).await;
            drop(conn);
        }));
        settle().await;
    }

    drop(held);
    for waiter in waiters {
        waiter.await.unwrap();
    }

    assert_eq!(*order.lock().unwrap(), vec![0, 1, 2, 3, 4]);
}

#[tokio::test]
async fn should_discardConnection_when_returnedClosed() {
    let (pool, counters) = pool(1);

    let mut conn = pool.acquire().await.unwrap();
    conn.state = ConnectionState::Closed;
    drop(conn);
    settle().await;
    let next = pool.acquire().await.unwrap();

    assert_eq!(next.id, 1);
    assert_eq!(counters.connects.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn should_resetBeforeReuse_when_returnedInTransaction() {
    let (pool, counters) = pool(1);

    let mut conn = pool.acquire().await.unwrap();
    conn.in_transaction = true;
    drop(conn);
    let next = pool.acquire().await.unwrap();

    assert_eq!(counters.resets.load(Ordering::SeqCst), 1);
    assert!(!next.in_transaction);
    assert_eq!(next.id, 0);
}

#[tokio::test]
async fn should_resetBeforeReuse_when_returnedNeedingRecovery() {
    let (pool, counters) = pool(1);

    let mut conn = pool.acquire().await.unwrap();
    conn.state = ConnectionState::NeedsRecovery;
    drop(conn);
    let next = pool.acquire().await.unwrap();

    assert_eq!(counters.resets.load(Ordering::SeqCst), 1);
    assert_eq!(next.state, ConnectionState::Ready);
}

#[tokio::test]
async fn should_openNewConnection_when_resetFails() {
    let (pool, counters) = pool(1);
    counters.fail_reset.store(1, Ordering::SeqCst);

    let mut conn = pool.acquire().await.unwrap();
    conn.in_transaction = true;
    drop(conn);
    let next = pool.acquire().await.unwrap();

    assert_eq!(next.id, 1);
    assert_eq!(pool.status().size, 1);
}

#[tokio::test(start_paused = true)]
async fn should_pingOnlyAfterIdlePeriod_when_checkingOut() {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .health_check_after(Duration::from_secs(30))
        .build()
        .unwrap();

    give_back(pool.acquire().await.unwrap()).await;
    give_back(pool.acquire().await.unwrap()).await;
    assert_eq!(counters.pings.load(Ordering::SeqCst), 0);
    tokio::time::advance(Duration::from_secs(31)).await;
    give_back(pool.acquire().await.unwrap()).await;

    assert_eq!(counters.pings.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn should_replaceConnection_when_maxLifetimeReached() {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .max_lifetime(Some(Duration::from_secs(60)))
        .idle_timeout(None)
        .build()
        .unwrap();

    give_back(pool.acquire().await.unwrap()).await;
    tokio::time::advance(Duration::from_secs(61)).await;
    let next = pool.acquire().await.unwrap();

    assert_eq!(next.id, 1);
    assert_eq!(counters.connects.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn should_rejectAcquire_when_poolClosed() {
    let (pool, counters) = pool(2);
    give_back(pool.acquire().await.unwrap()).await;

    pool.close().await;
    let error = pool.acquire().await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::PoolClosed);
    assert_eq!(counters.closes.load(Ordering::SeqCst), 1);
    assert_eq!(pool.status().size, 0);
}

#[tokio::test(start_paused = true)]
async fn should_wakeWaiters_when_poolClosed() {
    let (pool, _) = pool(1);
    let held = pool.acquire().await.unwrap();
    let waiter = {
        let pool = pool.clone();
        tokio::spawn(async move { pool.acquire().await })
    };
    settle().await;

    pool.close().await;
    let error = waiter.await.unwrap().unwrap_err();

    assert_eq!(error.kind(), ErrorKind::PoolClosed);
    drop(held);
}

#[tokio::test(start_paused = true)]
async fn should_notLeakCapacity_when_acquireCancelled() {
    let (pool, _) = pool(1);
    let held = pool.acquire().await.unwrap();

    let cancelled = tokio::time::timeout(Duration::from_millis(10), pool.acquire()).await;
    drop(held);
    let next = pool.acquire().await;

    assert!(cancelled.is_err());
    assert!(next.is_ok());
    assert_eq!(pool.status().waiting, 0);
}

#[tokio::test]
async fn should_reportConnectError_when_serverRefuses() {
    let (pool, counters) = pool(1);
    counters.fail_connect.store(1, Ordering::SeqCst);

    let error = pool.acquire().await.unwrap_err();
    counters.fail_connect.store(0, Ordering::SeqCst);
    let recovered = pool.acquire().await;

    assert_eq!(error.kind(), ErrorKind::Connect);
    assert!(recovered.is_ok());
    assert_eq!(pool.status().size, 1);
}

#[tokio::test(start_paused = true)]
async fn should_keepMinIdle_when_maintenanceRuns() {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .max_size(5)
        .min_idle(3)
        .build()
        .unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(counters.connects.load(Ordering::SeqCst), 3);
    assert_eq!(pool.status().idle, 3);
}

#[tokio::test]
async fn should_rejectBuild_when_optionsInvalid() {
    assert!(
        Pool::<Fake>::builder(FakeConfig::default())
            .max_size(0)
            .build()
            .is_err()
    );
    assert!(
        Pool::<Fake>::builder(FakeConfig::default())
            .max_size(1)
            .min_idle(2)
            .build()
            .is_err()
    );
}

#[derive(Default)]
struct Recorder {
    discards: Mutex<Vec<DiscardReason>>,
    timeouts: AtomicUsize,
}

impl PoolMetrics for Recorder {
    fn on_timeout(&self) {
        self.timeouts.fetch_add(1, Ordering::SeqCst);
    }

    fn on_discard(&self, reason: DiscardReason) {
        self.discards.lock().unwrap().push(reason);
    }
}

#[tokio::test(start_paused = true)]
async fn should_reportEvents_when_metricsConfigured() {
    let recorder = Arc::new(Recorder::default());
    let pool = Pool::<Fake>::builder(FakeConfig::default())
        .max_size(1)
        .acquire_timeout(Duration::from_millis(100))
        .metrics(recorder.clone())
        .build()
        .unwrap();

    let mut conn = pool.acquire().await.unwrap();
    assert!(pool.acquire().await.is_err());
    conn.state = ConnectionState::Closed;
    drop(conn);

    assert_eq!(recorder.timeouts.load(Ordering::SeqCst), 1);
    assert_eq!(
        *recorder.discards.lock().unwrap(),
        vec![DiscardReason::Closed]
    );
}

#[tokio::test(start_paused = true)]
async fn should_restoreSize_when_acquireCancelledDuringConnect() {
    let (pool, counters) = pool(2);
    counters.connect_delay_ms.store(500, Ordering::SeqCst);

    let cancelled = tokio::time::timeout(Duration::from_millis(10), pool.acquire()).await;
    counters.connect_delay_ms.store(0, Ordering::SeqCst);
    let next = pool.acquire().await;

    assert!(cancelled.is_err());
    assert!(next.is_ok());
    assert_eq!(pool.status().size, 1);
}

#[tokio::test(start_paused = true)]
async fn should_closeCandidate_when_acquireCancelledDuringRecovery() {
    let (pool, counters) = pool(2);
    give_back(pool.acquire().await.unwrap()).await;
    counters.degrade_idle.store(1, Ordering::SeqCst);
    counters.recover_delay_ms.store(500, Ordering::SeqCst);

    let cancelled = tokio::time::timeout(Duration::from_millis(10), pool.acquire()).await;
    settle().await;

    assert!(cancelled.is_err());
    assert_eq!(pool.status().size, 0);
    assert_eq!(counters.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn should_closeCandidate_when_acquireCancelledDuringPing() {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .max_size(2)
        .health_check_after(Duration::ZERO)
        .build()
        .unwrap();
    give_back(pool.acquire().await.unwrap()).await;
    counters.ping_delay_ms.store(500, Ordering::SeqCst);

    let cancelled = tokio::time::timeout(Duration::from_millis(10), pool.acquire()).await;
    settle().await;
    counters.ping_delay_ms.store(0, Ordering::SeqCst);
    let next = pool.acquire().await;

    assert!(cancelled.is_err());
    assert!(next.is_ok());
    assert_eq!(pool.status().size, 1);
    assert_eq!(counters.closes.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn should_neverExceedMaxSize_when_manyAcquiresCancelled() {
    let (pool, counters) = pool(3);
    counters.connect_delay_ms.store(50, Ordering::SeqCst);

    for _ in 0..20 {
        let _ = tokio::time::timeout(Duration::from_millis(5), pool.acquire()).await;
    }
    counters.connect_delay_ms.store(0, Ordering::SeqCst);
    let held: Vec<_> = futures_join(&pool, 3).await;

    assert_eq!(held.len(), 3);
    assert_eq!(pool.status().size, 3);
}

async fn futures_join(pool: &Pool<Fake>, count: usize) -> Vec<relate_pool::PooledConnection<Fake>> {
    let mut held = Vec::new();
    for _ in 0..count {
        held.push(pool.acquire().await.unwrap());
    }
    held
}

#[tokio::test]
async fn should_resetSession_when_cleanConnectionReturned() {
    let (pool, counters) = pool(1);

    give_back(pool.acquire().await.unwrap()).await;
    give_back(pool.acquire().await.unwrap()).await;

    assert_eq!(counters.resets.load(Ordering::SeqCst), 2);
    assert_eq!(counters.connects.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn should_skipReset_when_resetOnCheckinDisabled() {
    let config = FakeConfig::default();
    let counters = config.counters.clone();
    let pool = Pool::<Fake>::builder(config)
        .reset_on_checkin(false)
        .build()
        .unwrap();

    drop(pool.acquire().await.unwrap());
    drop(pool.acquire().await.unwrap());

    assert_eq!(counters.resets.load(Ordering::SeqCst), 0);
    assert_eq!(counters.connects.load(Ordering::SeqCst), 1);
}
