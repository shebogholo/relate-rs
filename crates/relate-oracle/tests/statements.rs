#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::ErrorKind;

#[tokio::test]
async fn should_fetchAllRows_when_resultSpansManyFetches() {
    let Some(mut conn) =
        common::connect_with(common::config().prefetch_rows(7).array_size(13)).await
    else {
        return;
    };

    let rows = conn
        .query(
            "select level, mod(level, 3), 'row ' || level from dual connect by level <= 10000",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(rows.len(), 10_000);
    for (index, row) in rows.iter().enumerate() {
        let expected = index as i64 + 1;
        assert_eq!(row.get::<i64>(0).unwrap(), expected);
        assert_eq!(row.get::<i64>(1).unwrap(), expected % 3);
        assert_eq!(row.get::<String>(2).unwrap(), format!("row {expected}"));
    }
}

#[tokio::test]
async fn should_bindByName_when_placeholdersRepeat() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let rows = conn
        .query_named(
            "select :a + :b, :a * 2, :\"MiXed\" from dual",
            &[("a", &5), ("B", &7), ("MiXed", &"q")],
        )
        .await
        .unwrap();

    assert_eq!(rows[0].get::<i32>(0).unwrap(), 12);
    assert_eq!(rows[0].get::<i32>(1).unwrap(), 10);
    assert_eq!(rows[0].get::<String>(2).unwrap(), "q");
}

#[tokio::test]
async fn should_rejectBindMismatch_when_countWrong() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .query("select :1, :2 from dual", &[&1])
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Encode);
    assert!(!error.may_have_reached_server());
    assert!(
        conn.query_named("select :a from dual", &[("b", &1)])
            .await
            .is_err()
    );
    assert_eq!(
        conn.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn should_reuseCachedCursor_when_statementRepeats() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let sql = "select :1 * 2 from dual";

    for value in 0..200i64 {
        let doubled: i64 = conn
            .query_one(sql, &[&value])
            .await
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(doubled, value * 2);
    }

    let open: i64 = conn
        .query_one(
            "select count(*) from v$open_cursor where sid = sys_context('userenv', 'sid') and sql_text like 'select :1 * 2%'",
            &[],
        )
        .await
        .map(|row| row.get(0).unwrap())
        .unwrap_or(1);
    assert!(open <= 1, "statement was parsed into {open} cursors");
}

#[tokio::test]
async fn should_notLeakCursors_when_manyDistinctStatementsRun() {
    let Some(mut conn) = common::connect_with(common::config().statement_cache_size(5)).await
    else {
        return;
    };

    for value in 0..400 {
        let sql = format!("select {value} from dual");
        let fetched: i64 = conn.query_one(&sql, &[]).await.unwrap().get(0).unwrap();
        assert_eq!(fetched, value);
    }

    let cursors: i64 = conn
        .query_one(
            "select value from v$mystat m join v$statname n on n.statistic# = m.statistic# where n.name = 'opened cursors current'",
            &[],
        )
        .await
        .map(|row| row.get(0).unwrap())
        .unwrap_or(0);
    assert!(cursors < 50, "{cursors} cursors are open");
}

#[tokio::test]
async fn should_reportRowCounts_when_dmlRuns() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_dml");
    conn.execute(
        &format!("create table {table} (id number, tag varchar2(10))"),
        &[],
    )
    .await
    .unwrap();

    let inserted = conn
        .execute(
            &format!("insert into {table} select level, 'x' from dual connect by level <= 25"),
            &[],
        )
        .await
        .unwrap();
    let updated = conn
        .execute(
            &format!("update {table} set tag = :1 where id > :2"),
            &[&"y", &20],
        )
        .await
        .unwrap();
    let deleted = conn
        .execute(&format!("delete from {table} where tag = 'x'"), &[])
        .await
        .unwrap();

    assert_eq!((inserted, updated, deleted), (25, 5, 20));
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_reparse_when_tableChangesUnderCachedCursor() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_alter");
    conn.execute(&format!("create table {table} (a number)"), &[])
        .await
        .unwrap();
    conn.execute(&format!("insert into {table} values (1)"), &[])
        .await
        .unwrap();
    conn.commit().await.unwrap();
    let sql = format!("select * from {table}");
    assert_eq!(conn.query(&sql, &[]).await.unwrap()[0].len(), 1);

    conn.execute(
        &format!("alter table {table} add (b varchar2(5) default 'new')"),
        &[],
    )
    .await
    .unwrap();
    let rows = conn.query(&sql, &[]).await.unwrap();

    assert_eq!(rows[0].len(), 2);
    assert_eq!(rows[0].get::<String>("B").unwrap(), "new");
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_runPlsqlWithBinds_when_blockUsesInputs() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_plsql");
    conn.execute(&format!("create table {table} (v number)"), &[])
        .await
        .unwrap();

    conn.execute(
        &format!(
            "begin insert into {table} values (:x); insert into {table} values (:x + 1); end;"
        ),
        &[&10],
    )
    .await
    .unwrap();

    let total: i64 = conn
        .query_one(&format!("select sum(v) from {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(total, 21);
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_returnEmptyAndOptional_when_noRows() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let rows = conn
        .query("select 1 from dual where 1 = 0", &[])
        .await
        .unwrap();
    let optional = conn
        .query_opt("select 1 from dual where 1 = 0", &[])
        .await
        .unwrap();
    let missing = conn
        .query_one("select 1 from dual where 1 = 0", &[])
        .await
        .unwrap_err();
    let too_many = conn
        .query_one("select level from dual connect by level <= 2", &[])
        .await
        .unwrap_err();

    assert!(rows.is_empty());
    assert!(optional.is_none());
    assert!(missing.is_connection_usable());
    assert!(too_many.is_connection_usable());
}

#[tokio::test]
async fn should_reportServerError_when_returningIntoTargetsMissingTable() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .execute(
            "insert into no_such_table_relate values (1) returning id into :1",
            &[&relate_oracle::Out::number()],
        )
        .await
        .unwrap_err();

    assert_eq!(error.code(), Some("ORA-00942"));
    assert!(error.is_connection_usable());
    assert_eq!(
        conn.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
}
