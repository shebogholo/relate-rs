#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{ConnectionState, ErrorKind};
use relate_oracle::Connection;

async fn assert_usable(conn: &mut Connection) {
    assert_eq!(conn.state(), ConnectionState::Ready);
    let row = conn.query_one("select 42 from dual", &[]).await.unwrap();
    assert_eq!(row.get::<i32>(0).unwrap(), 42);
}

async fn create_tables(conn: &mut Connection, parent: &str, child: &str) {
    conn.execute(
        &format!("create table {parent} (id number primary key, name varchar2(20) not null)"),
        &[],
    )
    .await
    .unwrap();
    conn.execute(
        &format!("create table {child} (id number primary key, parent_id number references {parent}(id), qty number check (qty > 0))"),
        &[],
    )
    .await
    .unwrap();
}

async fn drop_tables(conn: &mut Connection, tables: &[&str]) {
    for table in tables {
        let _ = conn
            .execute(&format!("drop table {table} purge"), &[])
            .await;
    }
}

#[tokio::test]
async fn should_reportOra00942_when_tableMissing_and_keepConnectionUsable() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .query("select * from no_such_table_xyz", &[])
        .await
        .unwrap_err();

    assert_eq!(error.code(), Some("ORA-00942"));
    assert_eq!(error.kind(), ErrorKind::UndefinedObject);
    assert!(error.is_connection_usable());
    assert!(error.to_string().starts_with("ORA-00942"), "{error}");
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_reportIntegrityErrors_when_constraintsViolated_and_keepConnectionUsable() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let parent = common::unique_name("rel_parent");
    let child = common::unique_name("rel_child");
    create_tables(&mut conn, &parent, &child).await;
    conn.execute(&format!("insert into {parent} values (1, 'a')"), &[])
        .await
        .unwrap();

    let duplicate = conn
        .execute(&format!("insert into {parent} values (1, 'b')"), &[])
        .await
        .unwrap_err();
    assert_usable(&mut conn).await;
    let missing_name = conn
        .execute(&format!("insert into {parent} (id) values (2)"), &[])
        .await
        .unwrap_err();
    assert_usable(&mut conn).await;
    let orphan = conn
        .execute(&format!("insert into {child} values (1, 99, 1)"), &[])
        .await
        .unwrap_err();
    assert_usable(&mut conn).await;
    let negative = conn
        .execute(&format!("insert into {child} values (2, 1, -5)"), &[])
        .await
        .unwrap_err();
    assert_usable(&mut conn).await;

    assert_eq!(
        (duplicate.code(), duplicate.kind()),
        (Some("ORA-00001"), ErrorKind::UniqueViolation)
    );
    assert_eq!(
        (missing_name.code(), missing_name.kind()),
        (Some("ORA-01400"), ErrorKind::NotNullViolation)
    );
    assert_eq!(
        (orphan.code(), orphan.kind()),
        (Some("ORA-02291"), ErrorKind::ForeignKeyViolation)
    );
    assert_eq!(
        (negative.code(), negative.kind()),
        (Some("ORA-02290"), ErrorKind::CheckViolation)
    );
    conn.rollback().await.unwrap();
    drop_tables(&mut conn, &[&child, &parent]).await;
}

#[tokio::test]
async fn should_reportSyntaxError_when_sqlInvalid() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn.query("select * frm dual", &[]).await.unwrap_err();

    assert_eq!(error.code(), Some("ORA-00923"));
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert!(error.as_database().unwrap().position.is_some());
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_reportError_when_failureHappensMidFetch() {
    let Some(mut conn) =
        common::connect_with(common::config().prefetch_rows(2).array_size(3)).await
    else {
        return;
    };

    let error = conn
        .query(
            "select 1 / (10 - level) from dual connect by level <= 20",
            &[],
        )
        .await
        .unwrap_err();

    assert_eq!(error.code(), Some("ORA-01476"));
    assert_eq!(error.kind(), ErrorKind::DataError);
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_reportPlsqlError_when_blockRaises() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .execute(
            "begin raise_application_error(-20001, 'custom failure'); end;",
            &[],
        )
        .await
        .unwrap_err();

    assert_eq!(error.code(), Some("ORA-20001"));
    assert!(error.to_string().contains("custom failure"));
    assert_usable(&mut conn).await;
}

#[tokio::test]
async fn should_surviveManyErrors_when_repeated() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    for _ in 0..50 {
        let error = conn
            .query("select * from no_such_table_xyz", &[])
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("ORA-00942"));
        let row = conn.query_one("select 1 from dual", &[]).await.unwrap();
        assert_eq!(row.get::<i32>(0).unwrap(), 1);
    }
}

#[tokio::test]
async fn should_failAuthentication_when_passwordWrong() {
    let config = common::config().password("definitely-wrong");

    let Err(error) = Connection::connect(config).await else {
        panic!("connecting with a wrong password succeeded");
    };

    assert_eq!(error.kind(), ErrorKind::Authentication, "{error:?}");
}
