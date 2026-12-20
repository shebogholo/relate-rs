#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use relate_oracle::{Config, Connection, Purity};
use relate_pool::Pool;

fn drcp_config(class: &str) -> Config {
    common::config().drcp(class)
}

async fn server_type(conn: &mut Connection) -> String {
    conn.query_one(
        "select server from v$session where sid = sys_context('userenv', 'sid')",
        &[],
    )
    .await
    .unwrap()
    .get(0)
    .unwrap()
}

#[tokio::test]
async fn should_runQueries_when_connectedThroughDrcp() {
    let Some(mut conn) = common::connect_with(drcp_config("RELATE_TEST")).await else {
        return;
    };

    let row = conn
        .query_one("select 41 + 1 from dual", &[])
        .await
        .unwrap();
    let server = server_type(&mut conn).await;

    assert_eq!(row.get::<i64>(0).unwrap(), 42);
    assert_eq!(server, "POOLED");
}

#[tokio::test]
async fn should_reattachAfterRelease_when_pooledThroughRelatePool() {
    if common::connect().await.is_none() {
        return;
    }
    let pool = Pool::<Connection>::builder(drcp_config("RELATE_POOL").purity(Purity::Default))
        .max_size(1)
        .acquire_timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    for round in 0..5i64 {
        let mut conn = pool.acquire().await.unwrap();
        conn.call(
            "begin dbms_session.set_identifier('round-' || :1); end;",
            &[&round],
        )
        .await
        .unwrap();
        let row = conn
            .query_one("select :1 * 2 from dual", &[&round])
            .await
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), round * 2);
        drop(conn);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut conn = pool.acquire().await.unwrap();
    let identifier: Option<String> = conn
        .query_one(
            "select sys_context('userenv', 'client_identifier') from dual",
            &[],
        )
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(identifier, None);
    assert_eq!(server_type(&mut conn).await, "POOLED");
}

#[test]
fn should_describePooledServer_when_drcpConfigured() {
    let config: Config =
        "oracle://u:p@localhost:1521/svc?server=pooled&pool_connection_class=APP&pool_purity=self"
            .parse()
            .unwrap();

    assert!(config.is_drcp());
}

#[tokio::test]
async fn should_closeCachedCursors_when_sessionReleased() {
    if common::connect().await.is_none() {
        return;
    }
    let pool = Pool::<Connection>::builder(drcp_config("RELATE_CURSORS"))
        .max_size(1)
        .acquire_timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    for round in 0..3i64 {
        let mut conn = pool.acquire().await.unwrap();
        for n in 0..20i64 {
            conn.query_one(
                &format!("select {n} + {round} + :1 as drcp_leak_probe from dual"),
                &[&round],
            )
            .await
            .unwrap();
        }
        drop(conn);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut conn = pool.acquire().await.unwrap();
    let open: i64 = conn
        .query_one(
            "select count(*) from v$open_cursor where sid = sys_context('userenv', 'sid') and sql_text like 'select % + % + :1 as drcp_leak_probe%'",
            &[],
        )
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert!(open < 20, "{open} cached cursors survived DRCP releases");
}
