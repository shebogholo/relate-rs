#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::time::Duration;

use relate_pool::Pool;
use relate_postgres::{Config, Connection};

const DEFAULT_URL: &str = "postgres://relate:relate@localhost:55417/relate?sslmode=disable";

fn config() -> Config {
    std::env::var("RELATE_POSTGRES_URL")
        .unwrap_or_else(|_| DEFAULT_URL.to_owned())
        .parse()
        .unwrap()
}

async fn pool(max_size: usize) -> Option<Pool<Connection>> {
    let pool = Pool::<Connection>::builder(config())
        .max_size(max_size)
        .acquire_timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    match pool.acquire().await {
        Ok(_) => Some(pool),
        Err(error) if std::env::var("RELATE_ALLOW_SKIP").is_ok() => {
            eprintln!("skipping: PostgreSQL is not reachable ({error})");
            None
        }
        Err(error) => panic!("PostgreSQL is required (set RELATE_ALLOW_SKIP=1 to skip): {error}"),
    }
}

#[tokio::test]
async fn should_rollBackOpenTransaction_when_connectionReturned() {
    let Some(pool) = pool(1).await else { return };
    let table = format!("pool_tx_{}", std::process::id());
    pool.acquire()
        .await
        .unwrap()
        .batch_execute(&format!("CREATE TABLE IF NOT EXISTS {table} (id int)"))
        .await
        .unwrap();

    {
        let mut conn = pool.acquire().await.unwrap();
        conn.batch_execute(&format!("BEGIN; INSERT INTO {table} VALUES (1)"))
            .await
            .unwrap();
    }
    let mut conn = pool.acquire().await.unwrap();
    let count: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(count, 0);
    assert!(!conn.is_in_transaction());
    conn.batch_execute(&format!("DROP TABLE {table}"))
        .await
        .unwrap();
}

#[tokio::test]
async fn should_recoverConnection_when_callFutureDroppedBeforeReturn() {
    let Some(pool) = pool(1).await else { return };
    let pid = pool.acquire().await.unwrap().process_id();

    {
        let mut conn = pool.acquire().await.unwrap();
        let _ = tokio::time::timeout(
            Duration::from_millis(100),
            conn.query("SELECT pg_sleep(5)", &[]),
        )
        .await;
    }
    let mut conn = pool.acquire().await.unwrap();
    let row = conn.query_one("SELECT 3", &[]).await.unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 3);
    assert_eq!(conn.process_id(), pid);
}

#[tokio::test]
async fn should_serveManyTasks_when_sharedAcrossTasks() {
    let Some(pool) = pool(4).await else { return };
    let mut tasks = Vec::new();

    for n in 0..40i32 {
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            let mut conn = pool.acquire().await.unwrap();
            conn.query_one("SELECT $1::int4 * 2", &[&n])
                .await
                .unwrap()
                .get::<i32>(0)
                .unwrap()
        }));
    }
    let mut total = 0;
    for task in tasks {
        total += task.await.unwrap();
    }

    assert_eq!(total, (0..40).map(|n| n * 2).sum::<i32>());
    assert!(pool.status().size <= 4);
}

#[tokio::test]
async fn should_clearSessionState_when_connectionReturnedToPool() {
    let Some(pool) = pool(1).await else { return };

    {
        let mut conn = pool.acquire().await.unwrap();
        conn.batch_execute("SET application_name = 'tenant_a'; SELECT pg_advisory_lock(777); LISTEN tenant_channel")
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut conn = pool.acquire().await.unwrap();
    let row = conn
        .query_one(
            "SELECT current_setting('application_name'), \
             (SELECT count(*)::int8 FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()), \
             (SELECT count(*)::int8 FROM pg_listening_channels())",
            &[],
        )
        .await
        .unwrap();

    assert_ne!(row.get::<String>(0).unwrap(), "tenant_a");
    assert_eq!(row.get::<i64>(1).unwrap(), 0);
    assert_eq!(row.get::<i64>(2).unwrap(), 0);
}
