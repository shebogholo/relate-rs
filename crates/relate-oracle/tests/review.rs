#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use relate_common::ConnectionState;

#[tokio::test]
async fn should_rollBackAbandonedTransaction_when_rollbackItselfIsInterrupted() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("RBACK").to_uppercase();
    conn.execute(&format!("create table {name} (id number)"), &[])
        .await
        .unwrap();

    for attempt in 0..40u64 {
        {
            let mut tx = conn.begin().await.unwrap();
            tx.execute(&format!("insert into {name} values (:1)"), &[&attempt])
                .await
                .unwrap();
        }
        let interrupt = Duration::from_micros(50 * attempt);
        let _ = tokio::time::timeout(interrupt, conn.query_one("select 1 from dual", &[])).await;
        if conn.state() == ConnectionState::Closed {
            conn = common::connect().await.unwrap();
        }
        let count: i64 = conn
            .query_one(&format!("select count(*) from {name}"), &[])
            .await
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(
            count, 0,
            "attempt {attempt}: abandoned insert was committed"
        );
    }
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_reportPackageStateDiscarded_when_plsqlBlockHitsRecompiledPackage() {
    let Some(mut user) = common::connect().await else {
        return;
    };
    let Some(mut admin) = common::connect().await else {
        return;
    };
    let package = common::unique_name("RELATE_PKG").to_uppercase();
    let spec = format!(
        "create or replace package {package} as counter number := 0; function bump return number; end;"
    );
    let body = |step: i64| {
        format!(
            "create or replace package body {package} as function bump return number is begin counter := counter + {step}; return counter; end; end;"
        )
    };
    admin.execute(&spec, &[]).await.unwrap();
    admin.execute(&body(1), &[]).await.unwrap();
    let block = format!("begin :1 := {package}.bump; end;");
    let out = relate_oracle::Out::number();
    user.call(&block, &[&out]).await.unwrap();

    admin.execute(&body(2), &[]).await.unwrap();
    let first = user.call(&block, &[&out]).await;
    let second = user.call(&block, &[&out]).await.unwrap();
    admin
        .execute(&format!("drop package {package}"), &[])
        .await
        .unwrap();

    let error = first.unwrap_err();
    assert_eq!(error.code(), Some("ORA-04068"), "{error:?}");
    assert!(error.is_connection_usable());
    assert_eq!(second.get::<i64>(0).unwrap(), 2);
}

async fn open_cursor_count(conn: &mut relate_oracle::Connection) -> i64 {
    conn.query_one(
        "select count(*) from v$open_cursor where sid = sys_context('userenv', 'sid') and sql_text like 'select :1 + 0 as leak%'",
        &[],
    )
    .await
    .unwrap()
    .get(0)
    .unwrap()
}

#[tokio::test]
async fn should_notLeakCursors_when_manyCallsAreAbandoned() {
    let Some(mut conn) = common::connect_with(common::config().statement_cache_size(5)).await
    else {
        return;
    };

    for round in 0..350i64 {
        let _ = tokio::time::timeout(
            Duration::ZERO,
            conn.query_one("select :1 + 0 as leak from dual", &[&round]),
        )
        .await;
    }
    let row = conn
        .query_one("select :1 + 0 as leak from dual", &[&7])
        .await
        .unwrap();
    let open = open_cursor_count(&mut conn).await;

    assert_eq!(row.get::<i64>(0).unwrap(), 7);
    assert!(open < 10, "{open} cursors still open after abandoned calls");
}

#[tokio::test]
async fn should_reportConfirmedCancel_when_breakInterruptsStatement() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .query(
            "select count(*) from (select level from dual connect by level <= 3000), (select level from dual connect by level <= 3000), (select level from dual connect by level <= 300)",
            &[],
        )
        .timeout(Duration::from_millis(500))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Timeout);
    assert!(!error.is_outcome_unknown(), "{error}");
    assert!(error.to_string().contains("confirmed"), "{error}");
}

#[tokio::test]
async fn should_reportUnknownOutcome_when_resultArrivesAfterDeadline() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("OUTCOME").to_uppercase();
    conn.execute(&format!("create table {name} (id number)"), &[])
        .await
        .unwrap();

    let mut saw_unknown = false;
    for attempt in 0..200u64 {
        let result = conn
            .execute(&format!("insert into {name} values (:1)"), &[&attempt])
            .timeout(Duration::from_micros(20 * attempt))
            .await;
        if let Err(error) = result {
            assert_eq!(error.kind(), relate_common::ErrorKind::Timeout);
            let known =
                error.to_string().contains("confirmed") || error.to_string().contains("never sent");
            assert_eq!(error.is_outcome_unknown(), !known, "{error}");
            saw_unknown |= error.is_outcome_unknown();
        }
    }
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert!(
        saw_unknown,
        "no attempt produced a timeout after the statement had been sent"
    );
}
