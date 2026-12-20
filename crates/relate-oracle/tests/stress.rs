#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use relate_common::ErrorKind;
use relate_oracle::Connection;
use relate_pool::Pool;

const MAX_SIZE: usize = 4;
const TASKS: usize = 12;
const MEDIUM_QUERY: &str = "select count(*) from (select level from dual connect by level <= 800), \
     (select level from dual connect by level <= 800), (select level from dual connect by level <= 20)";

fn duration() -> Duration {
    let seconds = std::env::var("RELATE_STRESS_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6);
    Duration::from_secs(seconds)
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn is_expected(error: &relate_common::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Timeout | ErrorKind::DataError | ErrorKind::UndefinedObject
    ) && error.is_connection_usable()
}

async fn one_round(pool: &Pool<Connection>, roll: u64, unexpected: &AtomicUsize) {
    let mut conn = match pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::PoolTimedOut, "{error}");
            return;
        }
    };
    let outcome = match roll % 7 {
        0 => conn
            .query(MEDIUM_QUERY, &[])
            .timeout(Duration::from_millis(20))
            .await
            .map(|_| ()),
        1 => {
            let _ = tokio::time::timeout(Duration::from_millis(15), conn.query(MEDIUM_QUERY, &[]))
                .await;
            Ok(())
        }
        2 => conn.execute("select 1/0 from dual", &[]).await.map(|_| ()),
        3 => conn
            .query("select * from no_such_table_relate", &[])
            .await
            .map(|_| ()),
        4 => {
            let mut tx = conn.begin().await.unwrap();
            tx.query("select 1 from dual", &[]).await.map(|_| ())
        }
        5 => conn
            .query("select level from dual connect by level <= 500", &[])
            .await
            .map(|rows| assert_eq!(rows.len(), 500)),
        _ => conn.query_one("select 7 from dual", &[]).await.map(|_| ()),
    };
    if let Err(error) = outcome
        && !is_expected(&error)
    {
        eprintln!("unexpected error: {error:?}");
        unexpected.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_neverLeakSessions_when_oracleCallsAreRandomlyCancelled() {
    common::connect().await.unwrap();
    let pool = Pool::<Connection>::builder(common::config())
        .max_size(MAX_SIZE)
        .acquire_timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let unexpected = Arc::new(AtomicUsize::new(0));
    let rounds = Arc::new(AtomicUsize::new(0));
    let deadline = Instant::now() + duration();

    let mut tasks = Vec::new();
    for seed in 0..TASKS as u64 {
        let pool = pool.clone();
        let unexpected = unexpected.clone();
        let rounds = rounds.clone();
        tasks.push(tokio::spawn(async move {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            while Instant::now() < deadline {
                one_round(&pool, next_random(&mut state), &unexpected).await;
                rounds.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut held = Vec::new();
    for _ in 0..MAX_SIZE {
        let mut conn = pool.acquire().await.unwrap();
        assert!(!conn.is_in_transaction());
        conn.query_one("select 1 from dual", &[]).await.unwrap();
        held.push(conn);
    }
    let status = pool.status();
    eprintln!(
        "rounds: {}, pool: {status:?}",
        rounds.load(Ordering::Relaxed)
    );
    assert_eq!(unexpected.load(Ordering::SeqCst), 0);
    assert!(status.size <= MAX_SIZE);
}
