#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::{Duration, Instant};

use relate_common::{ConnectionState, ErrorKind};
use relate_oracle::Connection;

const LONG_CPU_QUERY: &str = "select count(*) from (select level from dual connect by level <= 3000), \
     (select level from dual connect by level <= 3000), (select level from dual connect by level <= 300)";

const FOLLOW_UP_TIMEOUT: Duration = Duration::from_secs(30);

async fn assert_usable(conn: &mut Connection) {
    assert_eq!(conn.state(), ConnectionState::Ready);
    let row = conn.query_one("select 7 from dual", &[]).await.unwrap();
    assert_eq!(row.get::<i32>(0).unwrap(), 7);
}

async fn assert_usable_after_recovery(conn: &mut Connection) {
    let row = conn.query_one("select 7 from dual", &[]).await.unwrap();
    assert_eq!(row.get::<i32>(0).unwrap(), 7);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_cancelOnServer_when_timeoutElapses() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let started = Instant::now();

    let error = conn
        .query(LONG_CPU_QUERY, &[])
        .timeout(Duration::from_secs(1))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout, "{error:?}");
    assert!(error.is_connection_usable(), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "took {:?}",
        started.elapsed()
    );
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_applyConfiguredTimeout_when_noPerCallTimeout() {
    let config = common::config().statement_timeout(Some(Duration::from_millis(500)));
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };

    let error = conn.query(LONG_CPU_QUERY, &[]).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(error.is_connection_usable(), "{error:?}");
    assert_eq!(conn.state(), ConnectionState::Ready);
    let row = conn
        .query_one("select 7 from dual", &[])
        .timeout(FOLLOW_UP_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(row.get::<i32>(0).unwrap(), 7);
}

#[tokio::test]
async fn should_recoverOnNextUse_when_futureDropped() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let abandoned =
        tokio::time::timeout(Duration::from_millis(500), conn.query(LONG_CPU_QUERY, &[])).await;

    assert!(abandoned.is_err());
    assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    let started = Instant::now();
    assert_usable_after_recovery(&mut conn).await;
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "recovery took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn should_recover_when_futureDroppedDuringLargeFetch() {
    let Some(mut conn) = common::connect_with(common::config().array_size(10)).await else {
        return;
    };

    let abandoned = tokio::time::timeout(
        Duration::from_millis(50),
        conn.query(
            "select level, rpad('x', 500, 'y') from dual connect by level <= 200000",
            &[],
        ),
    )
    .await;

    assert!(abandoned.is_err());
    assert_usable_after_recovery(&mut conn).await;
}

#[tokio::test]
async fn should_recover_when_futureDroppedBeforeSending() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let future = std::future::IntoFuture::into_future(conn.query("select 1 from dual", &[]));
    drop(future);

    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_recoverRepeatedly_when_manyCallsCancelled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    for delay in [1u64, 10, 50, 100, 300] {
        let _ = tokio::time::timeout(
            Duration::from_millis(delay),
            conn.query(LONG_CPU_QUERY, &[]),
        )
        .await;
        assert_usable_after_recovery(&mut conn).await;
    }
}

#[tokio::test]
async fn should_recover_when_uninterruptibleCallEndsWithinDeadline() {
    let config = common::config().recovery_timeout(Duration::from_secs(10));
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };

    let error = conn
        .execute("begin dbms_session.sleep(2); end;", &[])
        .timeout(Duration::from_millis(300))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(error.is_connection_usable(), "{error:?}");
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_closeAndSayso_when_recoveryExceedsDeadline() {
    let config = common::config().recovery_timeout(Duration::from_millis(500));
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };

    let error = conn
        .execute("begin dbms_session.sleep(5); end;", &[])
        .timeout(Duration::from_millis(300))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    if error.is_connection_usable() {
        assert_usable(&mut conn).await;
    } else {
        assert_eq!(conn.state(), ConnectionState::Closed);
        let next = conn.query("select 1 from dual", &[]).await.unwrap_err();
        assert_eq!(next.kind(), ErrorKind::ConnectionLost);
        assert!(!next.may_have_reached_server());
    }
}

#[tokio::test]
async fn should_rollBack_when_transactionDropped() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_tx");
    conn.execute(&format!("create table {table} (id number)"), &[])
        .await
        .unwrap();
    {
        let mut tx = conn.begin().await.unwrap();
        tx.execute(&format!("insert into {table} values (:1)"), &[&1])
            .await
            .unwrap();
    }

    assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    assert!(conn.is_in_transaction());
    let count: i64 = conn
        .query_one(&format!("select count(*) from {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(count, 0);
    assert!(!conn.is_in_transaction());
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_persist_when_transactionCommitted() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_tx");
    conn.execute(&format!("create table {table} (id number)"), &[])
        .await
        .unwrap();

    let mut tx = conn.begin().await.unwrap();
    tx.execute(&format!("insert into {table} values (:1)"), &[&5])
        .await
        .unwrap();
    tx.commit().await.unwrap();

    assert!(!conn.is_in_transaction());
    let Some(mut other) = common::connect().await else {
        return;
    };
    let count: i64 = other
        .query_one(&format!("select count(*) from {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(count, 1);
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_refuseBegin_when_uncommittedWorkExists() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_tx");
    conn.execute(&format!("create table {table} (id number)"), &[])
        .await
        .unwrap();
    conn.execute(&format!("insert into {table} values (1)"), &[])
        .await
        .unwrap();

    assert!(conn.is_in_transaction());
    assert!(conn.begin().await.is_err());
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_closeCleanly_when_closeCalled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    conn.ping().await.unwrap();

    conn.close().await;
}
