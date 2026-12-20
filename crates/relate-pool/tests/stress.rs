#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use relate_common::ErrorKind;
use relate_pool::Pool;
use relate_postgres::{Config, Connection};

const DEFAULT_URL: &str = "postgres://relate:relate@localhost:55417/relate?sslmode=disable";
const MAX_SIZE: usize = 6;
const TASKS: usize = 24;

fn duration() -> Duration {
    let seconds = std::env::var("RELATE_STRESS_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4);
    Duration::from_secs(seconds)
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

async fn one_round(pool: &Pool<Connection>, roll: u64, unexpected: &AtomicUsize) {
    let mut conn = match pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::PoolTimedOut, "{error}");
            return;
        }
    };
    let outcome = match roll % 9 {
        0 => conn
            .query("SELECT pg_sleep(0.05)", &[])
            .timeout(Duration::from_millis(10))
            .await
            .map(|_| ()),
        1 => {
            let _ = tokio::time::timeout(
                Duration::from_millis(5),
                conn.query("SELECT pg_sleep(0.05)", &[]),
            )
            .await;
            Ok(())
        }
        2 => conn.execute("SELECT 1/0", &[]).await.map(|_| ()),
        3 => {
            let mut tx = conn.begin().await.unwrap();
            tx.execute("SELECT 1", &[]).await.map(|_| ())
        }
        4 => conn
            .query("SELECT g FROM generate_series(1, 2000) g", &[])
            .await
            .map(|rows| assert_eq!(rows.len(), 2000)),
        5 => stream_partially(&mut conn).await,
        6 => copy_rows(&mut conn).await,
        7 => failing_pipeline(&mut conn).await,
        _ => conn
            .query_one("SELECT $1::int8", &[&(roll as i64 & 0xffff)])
            .await
            .map(|_| ()),
    };
    if let Err(error) = outcome {
        let expected = matches!(error.kind(), ErrorKind::Timeout | ErrorKind::DataError);
        if !expected || !error.is_connection_usable() {
            eprintln!("unexpected error: {error:?}");
            unexpected.fetch_add(1, Ordering::SeqCst);
        }
    }
}

async fn stream_partially(conn: &mut Connection) -> Result<(), relate_common::Error> {
    let mut stream = conn
        .query_stream("SELECT g FROM generate_series(1, 50000) g", &[])
        .await?;
    for _ in 0..3 {
        stream.try_next().await?;
    }
    Ok(())
}

async fn copy_rows(conn: &mut Connection) -> Result<(), relate_common::Error> {
    conn.batch_execute("CREATE TEMP TABLE IF NOT EXISTS soak_copy (id int)")
        .await?;
    let mut sink = conn.copy_in("COPY soak_copy FROM STDIN").await?;
    for id in 0..50 {
        sink.send(format!("{id}\n").as_bytes()).await?;
    }
    sink.finish().await?;
    conn.batch_execute("TRUNCATE soak_copy").await
}

async fn failing_pipeline(conn: &mut Connection) -> Result<(), relate_common::Error> {
    let outcome = conn
        .pipeline()
        .add("SELECT 1", &[])
        .add("SELECT 1/0", &[])
        .add("SELECT 2", &[])
        .await;
    match outcome {
        Err(error) if error.kind() == ErrorKind::DataError => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Ok(()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_neverLeakConnections_when_callsAreRandomlyCancelled() {
    let url = std::env::var("RELATE_POSTGRES_URL").unwrap_or_else(|_| DEFAULT_URL.to_owned());
    let app = format!("relate_stress_{}", std::process::id());
    let config: Config = url.parse::<Config>().unwrap().application_name(app.clone());
    let pool = Pool::<Connection>::builder(config.clone())
        .max_size(MAX_SIZE)
        .acquire_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    if pool.acquire().await.is_err() && std::env::var("RELATE_ALLOW_SKIP").is_ok() {
        return;
    }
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
    tokio::time::sleep(Duration::from_millis(300)).await;

    let status = pool.status();
    let mut probe = Connection::connect(config.application_name("relate_stress_probe"))
        .await
        .unwrap();
    let stuck: i64 = probe
        .query_one(
            "SELECT count(*)::int8 FROM pg_stat_activity WHERE application_name = $1 AND state NOT IN ('idle')",
            &[&app],
        )
        .await
        .unwrap()
        .get(0)
        .unwrap();
    let open: i64 = probe
        .query_one(
            "SELECT count(*)::int8 FROM pg_stat_activity WHERE application_name = $1",
            &[&app],
        )
        .await
        .unwrap()
        .get(0)
        .unwrap();

    eprintln!(
        "rounds: {}, pool: {status:?}, server sessions: {open}",
        rounds.load(Ordering::Relaxed)
    );
    assert_eq!(unexpected.load(Ordering::SeqCst), 0);
    assert!(status.size <= MAX_SIZE);
    assert_eq!(status.in_use, 0);
    assert_eq!(status.waiting, 0);
    assert!(
        open as usize <= MAX_SIZE,
        "{open} server sessions for a pool of {MAX_SIZE}"
    );
    assert_eq!(stuck, 0, "sessions left busy or in a transaction");
}
