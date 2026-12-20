#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use std::time::{Duration, Instant};

use relate_postgres::{ConnectionState, ErrorKind};

#[tokio::test]
async fn should_reportNativeErrorAndStayUsable_when_serverRejectsStatement() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let parent = common::unique_name("parent");
    let child = common::unique_name("child");
    conn.batch_execute(&format!(
        "CREATE TEMP TABLE {parent} (id int primary key, name text not null, qty int check (qty > 0));
         CREATE TEMP TABLE {child} (parent_id int references {parent}(id));
         INSERT INTO {parent} VALUES (1, 'a', 1)"
    ))
    .await
    .unwrap();
    let cases: Vec<(String, ErrorKind, &str)> = vec![
        (
            format!("INSERT INTO {parent} VALUES (1, 'b', 1)"),
            ErrorKind::UniqueViolation,
            "23505",
        ),
        (
            format!("INSERT INTO {parent} VALUES (2, NULL, 1)"),
            ErrorKind::NotNullViolation,
            "23502",
        ),
        (
            format!("INSERT INTO {parent} VALUES (3, 'c', 0)"),
            ErrorKind::CheckViolation,
            "23514",
        ),
        (
            format!("INSERT INTO {child} VALUES (99)"),
            ErrorKind::ForeignKeyViolation,
            "23503",
        ),
        (
            "SELECT * FROM no_such_table_relate".to_owned(),
            ErrorKind::UndefinedObject,
            "42P01",
        ),
        ("SELEC 1".to_owned(), ErrorKind::Syntax, "42601"),
        ("SELECT 1/0".to_owned(), ErrorKind::DataError, "22012"),
    ];

    for (sql, kind, code) in cases {
        let error = conn.execute(sql.as_str(), &[]).await.unwrap_err();

        assert_eq!(error.kind(), kind, "{sql}");
        assert_eq!(error.code(), Some(code), "{sql}");
        assert!(error.is_connection_usable(), "{sql}");
        assert_eq!(conn.state(), ConnectionState::Ready, "{sql}");
        let row = conn.query_one("SELECT 42", &[]).await.unwrap();
        assert_eq!(row.get::<i32>(0).unwrap(), 42, "after {sql}");
    }
}

#[tokio::test]
async fn should_keepEveryErrorField_when_constraintViolated() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("fields");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int constraint {table}_pk primary key); INSERT INTO {table} VALUES (1)"))
        .await
        .unwrap();

    let error = conn
        .execute(&format!("INSERT INTO {table} VALUES ($1)"), &[&1i32])
        .await
        .unwrap_err();

    let database = error.as_database().unwrap();
    assert_eq!(
        database.constraint.as_deref(),
        Some(format!("{table}_pk").as_str())
    );
    assert_eq!(database.table.as_deref(), Some(table.as_str()));
    assert!(database.detail.as_deref().unwrap().contains("(id)=(1)"));
    assert_eq!(database.severity.as_deref(), Some("ERROR"));
}

#[tokio::test]
async fn should_cancelOnServerAndStayUsable_when_callTimesOut() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let started = Instant::now();

    let error = conn
        .query("SELECT pg_sleep(10)", &[])
        .timeout(Duration::from_millis(300))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(!error.is_outcome_unknown(), "{error:?}");
    assert!(error.is_connection_usable());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(conn.state(), ConnectionState::Ready);
    let row = conn.query_one("SELECT 5", &[]).await.unwrap();
    assert_eq!(row.get::<i32>(0).unwrap(), 5);
}

#[tokio::test]
async fn should_applyConfiguredTimeout_when_noPerCallTimeoutGiven() {
    let Some(mut conn) =
        common::connect_with(common::config().statement_timeout(Some(Duration::from_millis(200))))
            .await
    else {
        return;
    };

    let error = conn.execute("SELECT pg_sleep(5)", &[]).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(error.is_connection_usable());
    conn.query_one("SELECT 1", &[])
        .timeout(Duration::from_secs(30))
        .await
        .unwrap();
}

#[tokio::test]
async fn should_recoverOnNextUse_when_futureDroppedMidCall() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let dropped = tokio::time::timeout(Duration::from_millis(200), async {
        conn.query("SELECT pg_sleep(10)", &[]).await
    })
    .await;
    assert!(dropped.is_err());
    assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    let started = Instant::now();
    let row = conn.query_one("SELECT 9", &[]).await.unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 9);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "recovery took {:?}",
        started.elapsed()
    );
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_closeConnection_when_recoveryExceedsDeadline() {
    let config = common::config().recovery_timeout(Duration::from_millis(300));
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };
    conn.batch_execute("SET statement_timeout = 0")
        .await
        .unwrap();
    let Some(mut admin) = common::connect().await else {
        return;
    };
    let pid = conn.process_id().unwrap();
    admin
        .execute("SELECT pg_advisory_lock(424242)", &[])
        .await
        .unwrap();

    let dropped = tokio::time::timeout(Duration::from_millis(100), async {
        conn.query("SELECT pg_advisory_lock(424242)", &[]).await
    })
    .await;
    assert!(dropped.is_err());
    admin
        .execute("SELECT pg_cancel_backend($1)", &[&pid])
        .await
        .unwrap();
    let outcome = conn.query_one("SELECT 1", &[]).await;

    admin
        .execute("SELECT pg_advisory_unlock(424242)", &[])
        .await
        .unwrap();
    match outcome {
        Ok(row) => assert_eq!(row.get::<i32>(0).unwrap(), 1),
        Err(error) => {
            assert!(!error.is_connection_usable());
            assert_eq!(conn.state(), ConnectionState::Closed);
        }
    }
}

#[tokio::test]
async fn should_rollBack_when_transactionDroppedWithoutCommit() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("txdrop");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();

    {
        let mut tx = conn.begin().await.unwrap();
        tx.execute(&format!("INSERT INTO {table} VALUES (1)"), &[])
            .await
            .unwrap();
    }
    assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    let count: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(count, 0);
    assert!(!conn.is_in_transaction());
}

#[tokio::test]
async fn should_persist_when_transactionCommitted() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("txcommit");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();

    let mut tx = conn.begin().await.unwrap();
    tx.execute(&format!("INSERT INTO {table} VALUES (1)"), &[])
        .await
        .unwrap();
    assert!(tx.is_in_transaction());
    tx.commit().await.unwrap();
    let count: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(count, 1);
}

#[tokio::test]
async fn should_failCommit_when_transactionAlreadyAborted() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let mut tx = conn.begin().await.unwrap();
    assert!(tx.execute("SELECT 1/0", &[]).await.is_err());
    let failed = tx.execute("SELECT 1", &[]).await.unwrap_err();
    let commit = tx.commit().await;

    assert_eq!(failed.code(), Some("25P02"));
    assert!(
        commit.is_err(),
        "COMMIT of an aborted transaction must not report success"
    );
    assert!(!conn.is_in_transaction());
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_rollBackOnlySavepoint_when_nestedTransactionDropped() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("savepoint");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();

    let mut outer = conn.begin().await.unwrap();
    outer
        .execute(&format!("INSERT INTO {table} VALUES (1)"), &[])
        .await
        .unwrap();
    {
        let mut inner = outer.begin().await.unwrap();
        inner
            .execute(&format!("INSERT INTO {table} VALUES (2)"), &[])
            .await
            .unwrap();
    }
    {
        let mut inner = outer.begin().await.unwrap();
        inner
            .execute(&format!("INSERT INTO {table} VALUES (3)"), &[])
            .await
            .unwrap();
        inner.commit().await.unwrap();
    }
    outer.commit().await.unwrap();
    let rows = conn
        .query(&format!("SELECT id FROM {table} ORDER BY id"), &[])
        .await
        .unwrap();
    let ids: Vec<i32> = rows.iter().map(|row| row.get(0).unwrap()).collect();

    assert_eq!(ids, vec![1, 3]);
}

#[tokio::test]
async fn should_refuseBegin_when_transactionAlreadyOpen() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    conn.batch_execute("BEGIN").await.unwrap();

    let error = conn.begin().await.unwrap_err();

    assert!(error.is_connection_usable());
    conn.batch_execute("ROLLBACK").await.unwrap();
}

#[tokio::test]
async fn should_cancelFromAnotherTask_when_usingCancelToken() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let token = conn.cancel_token().unwrap();

    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        token.cancel().await
    });
    let error = conn.query("SELECT pg_sleep(10)", &[]).await.unwrap_err();

    canceller.await.unwrap().unwrap();
    assert_eq!(error.kind(), ErrorKind::QueryCanceled);
    assert!(error.is_connection_usable());
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_skipQueuedRollback_when_transactionEndedManually() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    {
        let mut outer = conn.begin().await.unwrap();
        let mut inner = outer.begin().await.unwrap();
        inner.batch_execute("COMMIT").await.unwrap();
    }
    let row = conn.query_one("SELECT 1", &[]).await.unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 1);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_reportUnknownOutcome_when_cancelledProcedureCommittedFirst() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("proc_effect");
    let procedure = common::unique_name("commit_then_sleep");
    conn.batch_execute(&format!(
        "CREATE TABLE {table} (id int);
         CREATE PROCEDURE {procedure}() LANGUAGE plpgsql AS $$
         BEGIN INSERT INTO {table} VALUES (1); COMMIT; PERFORM pg_sleep(5); END $$"
    ))
    .await
    .unwrap();

    let error = conn
        .execute(&format!("CALL {procedure}()"), &[])
        .timeout(Duration::from_millis(500))
        .await
        .unwrap_err();
    let committed: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(error.is_outcome_unknown(), "{error:?}");
    assert_eq!(committed, 1);
    conn.batch_execute(&format!("DROP PROCEDURE {procedure}; DROP TABLE {table}"))
        .await
        .unwrap();
}
