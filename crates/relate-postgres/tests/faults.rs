#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use std::time::{Duration, Instant};

use common::proxy::Proxy;
use relate_postgres::{Config, Connection, ConnectionState, ErrorKind};

const TARGET: &str = "127.0.0.1:55417";

async fn through_proxy(proxy: &Proxy, recovery: Duration) -> Option<Connection> {
    if std::env::var("RELATE_POSTGRES_URL").is_ok() {
        return None;
    }
    let config: Config = format!(
        "postgres://relate:relate@127.0.0.1:{}/relate?sslmode=disable",
        proxy.port
    )
    .parse()
    .unwrap();
    common::connect_with(config.recovery_timeout(recovery)).await
}

#[tokio::test]
async fn should_closeWithConnectionLost_when_resetMidResponse() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = through_proxy(&proxy, Duration::from_secs(1)).await else {
        return;
    };

    let cutter = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            proxy.cut();
        })
    };
    let result = conn
        .query(
            "SELECT g, repeat('x', 200) FROM generate_series(1, 2000000) g",
            &[],
        )
        .await;
    cutter.await.unwrap();

    let error = result.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionLost);
    assert!(!error.is_connection_usable());
    assert!(!error.is_retryable());
    assert_eq!(conn.state(), ConnectionState::Closed);
}

#[tokio::test]
async fn should_closeWithinRecoveryDeadline_when_serverStallsAfterTimeout() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = through_proxy(&proxy, Duration::from_millis(500)).await else {
        return;
    };
    proxy.stall();
    let started = Instant::now();

    let error = conn
        .query("SELECT 1", &[])
        .timeout(Duration::from_millis(200))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(!error.is_connection_usable());
    assert_eq!(conn.state(), ConnectionState::Closed);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn should_decodeCorrectly_when_bytesArriveOneAtATime() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = through_proxy(&proxy, Duration::from_secs(5)).await else {
        return;
    };
    proxy.drip();

    let rows = conn
        .query("SELECT g, md5(g::text) FROM generate_series(1, 50) g", &[])
        .await
        .unwrap();
    proxy.pass();

    assert_eq!(rows.len(), 50);
    assert_eq!(rows[49].get::<i32>(0).unwrap(), 50);
    assert_eq!(
        rows[0].get::<String>(1).unwrap(),
        "c4ca4238a0b923820dcc509a6f75849b"
    );
}

#[tokio::test]
async fn should_recoverConnection_when_slowServerCatchesUp() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = through_proxy(&proxy, Duration::from_secs(5)).await else {
        return;
    };

    proxy.stall();
    let dropped =
        tokio::time::timeout(Duration::from_millis(100), conn.query("SELECT 1", &[])).await;
    assert!(dropped.is_err());
    proxy.pass();
    let row = conn.query_one("SELECT 2", &[]).await.unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 2);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_failConnect_when_serverUnreachableWithinTimeout() {
    let config: Config =
        "postgres://relate:relate@10.255.255.1:5432/relate?sslmode=disable&connect_timeout=1"
            .parse()
            .unwrap();
    let started = Instant::now();

    let error = Connection::connect(config).await.unwrap_err();

    assert!(matches!(error.kind(), ErrorKind::Connect));
    assert!(error.is_retryable());
    assert!(started.elapsed() < Duration::from_secs(3));
}

async fn stalled_with_timeout(proxy: &Proxy) -> Option<Connection> {
    if std::env::var("RELATE_POSTGRES_URL").is_ok() {
        return None;
    }
    let config: Config = format!(
        "postgres://relate:relate@127.0.0.1:{}/relate?sslmode=disable",
        proxy.port
    )
    .parse()
    .unwrap();
    common::connect_with(
        config
            .statement_timeout(Some(Duration::from_millis(300)))
            .recovery_timeout(Duration::from_millis(500)),
    )
    .await
}

#[tokio::test]
async fn should_timeOutCommit_when_serverStallsDuringCommit() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = stalled_with_timeout(&proxy).await else {
        return;
    };
    let mut tx = conn.begin().await.unwrap();
    tx.execute("SELECT 1", &[]).await.unwrap();
    proxy.stall();
    let started = Instant::now();

    let error = tx.commit().await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout, "{error:?}");
    assert!(error.is_outcome_unknown(), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn should_timeOutBatch_when_serverStalls() {
    let proxy = Proxy::start(TARGET).await;
    let Some(mut conn) = stalled_with_timeout(&proxy).await else {
        return;
    };
    proxy.stall();
    let started = Instant::now();

    let error = conn.batch_execute("SELECT 1").await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout, "{error:?}");
    assert!(error.is_outcome_unknown());
    assert!(started.elapsed() < Duration::from_secs(3));
}
