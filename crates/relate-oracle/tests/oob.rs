#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::{Duration, Instant};

use relate_common::{ConnectionState, ErrorKind};

fn expects_out_of_band_breaks() -> bool {
    std::env::var("RELATE_ORACLE_EXPECT_OOB").is_ok_and(|value| value == "1")
}

#[tokio::test]
async fn should_interruptSleepingCall_when_outOfBandBreakAvailable() {
    if !expects_out_of_band_breaks() {
        return;
    }
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let started = Instant::now();

    let error = conn
        .execute("begin dbms_session.sleep(20); end;", &[])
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
    assert_eq!(conn.state(), ConnectionState::Ready);
    assert_eq!(
        conn.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn should_interruptLockWait_when_outOfBandBreakAvailable() {
    if !expects_out_of_band_breaks() {
        return;
    }
    let Some(mut holder) = common::connect().await else {
        return;
    };
    let Some(mut waiter) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_oob_lock");
    holder
        .execute(&format!("create table {table} (id number)"), &[])
        .await
        .unwrap();
    holder
        .execute(&format!("insert into {table} values (1)"), &[])
        .await
        .unwrap();
    holder.commit().await.unwrap();
    holder
        .execute(&format!("update {table} set id = 2"), &[])
        .await
        .unwrap();
    let started = Instant::now();

    let error = waiter
        .execute(&format!("update {table} set id = 3"), &[])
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
    assert_eq!(
        waiter.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
    holder.rollback().await.unwrap();
    holder
        .execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}
