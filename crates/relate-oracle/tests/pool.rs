#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use relate_oracle::{Connection, SessionReset};
use relate_pool::Pool;

async fn single_session_pool(reset: SessionReset) -> Option<Pool<Connection>> {
    common::connect().await?;
    Some(
        Pool::<Connection>::builder(common::config().session_reset(reset))
            .max_size(1)
            .acquire_timeout(Duration::from_secs(10))
            .build()
            .unwrap(),
    )
}

async fn session_id(conn: &mut Connection) -> i64 {
    conn.query_one("select sys_context('userenv', 'sid') from dual", &[])
        .await
        .unwrap()
        .get(0)
        .unwrap()
}

#[tokio::test]
async fn should_clearSessionState_when_connectionReturnedToPool() {
    let Some(pool) = single_session_pool(SessionReset::Standard).await else {
        return;
    };

    let first_sid = {
        let mut conn = pool.acquire().await.unwrap();
        conn.call("begin dbms_session.set_identifier('borrower-one'); dbms_application_info.set_module('mod-one', 'act-one'); end;", &[])
            .await
            .unwrap();
        conn.execute("alter session set current_schema = SYS", &[])
            .await
            .unwrap();
        session_id(&mut conn).await
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut conn = pool.acquire().await.unwrap();
    let row = conn
        .query_one(
            "select sys_context('userenv', 'client_identifier'), sys_context('userenv', 'module'), sys_context('userenv', 'current_schema'), sys_context('userenv', 'session_user') from dual",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(
        session_id(&mut conn).await,
        first_sid,
        "pool should reuse the same session"
    );
    assert_eq!(row.get::<Option<String>>(0).unwrap(), None);
    assert_eq!(row.get::<Option<String>>(1).unwrap(), None);
    assert_eq!(row.get::<String>(2).unwrap(), row.get::<String>(3).unwrap());
}

#[tokio::test]
async fn should_resetPackageState_when_connectionReturnedToPool() {
    let Some(pool) = single_session_pool(SessionReset::Standard).await else {
        return;
    };
    let package = common::unique_name("RELATE_STATE").to_uppercase();
    {
        let mut conn = pool.acquire().await.unwrap();
        conn.execute(
            &format!("create or replace package {package} as value number := 0; end;"),
            &[],
        )
        .await
        .unwrap();
        conn.call(&format!("begin {package}.value := 42; end;"), &[])
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut conn = pool.acquire().await.unwrap();
    let out = relate_oracle::Out::number();
    let values = conn
        .call(&format!("begin :1 := {package}.value; end;"), &[&out])
        .await
        .unwrap();
    conn.execute(&format!("drop package {package}"), &[])
        .await
        .unwrap();

    assert_eq!(values.get::<i64>(0).unwrap(), 0);
}

#[tokio::test]
async fn should_onlyRollBack_when_sessionResetIsNone() {
    let Some(pool) = single_session_pool(SessionReset::None).await else {
        return;
    };
    let name = common::unique_name("POOLTX").to_uppercase();
    {
        let mut conn = pool.acquire().await.unwrap();
        conn.execute(&format!("create table {name} (id number)"), &[])
            .await
            .unwrap();
        conn.execute(&format!("insert into {name} values (1)"), &[])
            .await
            .unwrap();
        conn.call("begin dbms_session.set_identifier('kept'); end;", &[])
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut conn = pool.acquire().await.unwrap();
    let count: i64 = conn
        .query_one(&format!("select count(*) from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    let identifier: Option<String> = conn
        .query_one(
            "select sys_context('userenv', 'client_identifier') from dual",
            &[],
        )
        .await
        .unwrap()
        .get(0)
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(count, 0);
    assert_eq!(identifier.as_deref(), Some("kept"));
}
