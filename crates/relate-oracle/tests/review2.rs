#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use relate_common::ConnectionState;
use relate_oracle::Connection;

async fn count(conn: &mut Connection, table: &str) -> i64 {
    conn.query_one(&format!("select count(*) from {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap()
}

#[tokio::test]
async fn should_rollBackUncommittedWork_when_connectionClosed() {
    let Some(mut setup) = common::connect().await else {
        return;
    };
    let name = common::unique_name("CLOSERB").to_uppercase();
    setup
        .execute(&format!("create table {name} (id number)"), &[])
        .await
        .unwrap();

    let mut conn = common::connect().await.unwrap();
    conn.execute(&format!("insert into {name} values (1)"), &[])
        .await
        .unwrap();
    conn.close().await;
    let mut dropped = common::connect().await.unwrap();
    dropped
        .execute(&format!("insert into {name} values (2)"), &[])
        .await
        .unwrap();
    let _ = tokio::time::timeout(Duration::ZERO, dropped.query("select 1 from dual", &[])).await;
    dropped.close().await;
    let visible = count(&mut setup, &name).await;
    setup
        .execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(visible, 0, "close() committed uncommitted work");
    assert_eq!(setup.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_createTrigger_when_bodyReferencesNewAndOld() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("TRG").to_uppercase();
    conn.execute(
        &format!("create table {name} (id number, doubled number)"),
        &[],
    )
    .await
    .unwrap();

    conn.execute(
        &format!("create or replace trigger {name}_T before insert on {name} for each row begin :new.doubled := :new.id * 2; end;"),
        &[],
    )
    .await
    .unwrap();
    conn.execute(&format!("insert into {name} (id) values (21)"), &[])
        .await
        .unwrap();
    let doubled: i64 = conn
        .query_one(&format!("select doubled from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(doubled, 42);
}

#[tokio::test]
async fn should_reportUnknownOutcome_when_responseFailsAfterBlockRan() {
    let config = common::config().max_value_size(4096).max_message_size(8192);
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };
    let out = relate_oracle::Out::varchar(32767);

    let error = conn
        .call("begin :1 := rpad('x', 20000, 'x'); end;", &[&out])
        .await
        .unwrap_err();

    assert!(error.is_outcome_unknown(), "{error:?}");
    assert!(!error.is_connection_usable());
}

#[tokio::test]
async fn should_reportUnknownOutcome_when_plsqlBlockIsCancelled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .call(
            "declare n number := 0; begin for i in 1 .. 1000000000 loop n := n + 1; end loop; end;",
            &[],
        )
        .timeout(Duration::from_millis(500))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Timeout);
    assert!(error.is_outcome_unknown(), "{error}");
    if conn.state() == ConnectionState::Ready {
        conn.query_one("select 1 from dual", &[]).await.unwrap();
    }
}

#[tokio::test]
async fn should_openSessionAsTarget_when_connectingThroughProxy() {
    let Some(_probe) = common::connect().await else {
        return;
    };
    let config = common::config().proxy_user("RELATE_TARGET");

    let mut conn = Connection::connect(config).await.unwrap();
    let row = conn
        .query_one(
            "select sys_context('userenv', 'session_user'), sys_context('userenv', 'proxy_user') from dual",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<String>(0).unwrap(), "RELATE_TARGET");
    assert_eq!(row.get::<String>(1).unwrap(), "RELATE");
}

#[tokio::test]
async fn should_refuseProxy_when_targetDoesNotAllowIt() {
    let Some(_probe) = common::connect().await else {
        return;
    };

    let error = Connection::connect(common::config().proxy_user("SYSTEM"))
        .await
        .unwrap_err();

    assert_eq!(
        error.kind(),
        relate_common::ErrorKind::Authentication,
        "{error:?}"
    );
}
