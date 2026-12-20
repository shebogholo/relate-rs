#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::ConnectionState;
use relate_oracle::{Connection, Out};

async fn table(conn: &mut Connection, prefix: &str) -> String {
    let name = common::unique_name(prefix).to_uppercase();
    conn.execute(
        &format!("create table {name} (id number primary key, label varchar2(40) not null)"),
        &[],
    )
    .await
    .unwrap();
    name
}

async fn drop_table(conn: &mut Connection, name: &str) {
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_returnGeneratedValues_when_insertUsesReturningInto() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "RET").await;

    let rows = conn
        .query(
            &format!("insert into {name} (id, label) values (:1, :2) returning id * 10, label || '!' into :3, :4"),
            &[&7, &"seven", &Out::number(), &Out::varchar(50)],
        )
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<i64>(0).unwrap(), 70);
    assert_eq!(rows[0].get::<String>(1).unwrap(), "seven!");
}

#[tokio::test]
async fn should_returnEveryAffectedRow_when_updateUsesReturningInto() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "RETUPD").await;
    for id in 1..=4 {
        conn.execute(&format!("insert into {name} values (:1, 'x')"), &[&id])
            .await
            .unwrap();
    }

    let rows = conn
        .query(
            &format!(
                "update {name} set label = 'y' || id where id > :1 returning id, label into :2, :3"
            ),
            &[&1, &Out::number(), &Out::varchar(40)],
        )
        .await
        .unwrap();
    let affected = conn
        .execute(
            &format!("delete from {name} where id <= :1 returning id into :2"),
            &[&2, &Out::number()],
        )
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    let mut ids: Vec<i64> = rows.iter().map(|row| row.get(0).unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![2, 3, 4]);
    assert!(
        rows.iter()
            .all(|row| row.get::<String>(1).unwrap().starts_with('y'))
    );
    assert_eq!(affected, 2);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_returnNoRows_when_returningStatementMatchesNothing() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "RETNONE").await;

    let rows = conn
        .query(
            &format!("delete from {name} where id = :1 returning label into :2"),
            &[&1, &Out::varchar(40)],
        )
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert!(rows.is_empty());
}

#[tokio::test]
async fn should_insertEveryRow_when_executingMany() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANY").await;
    let ids: Vec<i64> = (1..=1000).collect();
    let labels: Vec<String> = ids.iter().map(|id| format!("label {id}")).collect();
    let rows: Vec<[relate_oracle::Param<'_>; 2]> = ids
        .iter()
        .zip(&labels)
        .map(|(id, label)| {
            [
                id as relate_oracle::Param<'_>,
                label as relate_oracle::Param<'_>,
            ]
        })
        .collect();
    let row_refs: Vec<&[relate_oracle::Param<'_>]> = rows.iter().map(|row| &row[..]).collect();

    let outcome = conn
        .execute_many(
            &format!("insert into {name} (id, label) values (:1, :2)"),
            &row_refs,
        )
        .await
        .unwrap();
    let count: i64 = conn
        .query_one(&format!("select count(*) from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(outcome.row_counts.len(), 1000);
    assert_eq!(outcome.total_rows(), 1000);
    assert!(outcome.errors.is_empty());
    assert_eq!(count, 1000);
}

#[tokio::test]
async fn should_reportRowCountPerRow_when_updatingMany() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANYUPD").await;
    for id in 1..=6 {
        conn.execute(
            &format!("insert into {name} values (:1, :2)"),
            &[&id, &(if id % 2 == 0 { "even" } else { "odd" })],
        )
        .await
        .unwrap();
    }
    let even = "even";
    let odd = "odd";
    let none = "none";
    let rows: [&[relate_oracle::Param<'_>]; 3] = [&[&even], &[&odd], &[&none]];

    let outcome = conn
        .execute_many(
            &format!("update {name} set id = id + 100 where label = :1"),
            &rows,
        )
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(outcome.row_counts, vec![3, 3, 0]);
}

#[tokio::test]
async fn should_collectRowErrors_when_batchErrorsEnabled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANYERR").await;
    let rows: [&[relate_oracle::Param<'_>]; 4] = [
        &[&1, &"a"],
        &[&1, &"duplicate"],
        &[&2, &None::<String>],
        &[&3, &"c"],
    ];

    let outcome = conn
        .execute_many(
            &format!("insert into {name} (id, label) values (:1, :2)"),
            &rows,
        )
        .batch_errors(true)
        .await
        .unwrap();
    let count: i64 = conn
        .query_one(&format!("select count(*) from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    drop_table(&mut conn, &name).await;

    let offsets: Vec<u64> = outcome.errors.iter().map(|error| error.offset).collect();
    assert_eq!(offsets, vec![1, 2]);
    assert_eq!(outcome.errors[0].error.code, "ORA-00001");
    assert_eq!(outcome.errors[1].error.code, "ORA-01400");
    assert_eq!(count, 2);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_stopAtFirstError_when_batchErrorsDisabled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANYSTOP").await;
    let rows: [&[relate_oracle::Param<'_>]; 3] = [&[&1, &"a"], &[&1, &"b"], &[&2, &"c"]];

    let error = conn
        .execute_many(
            &format!("insert into {name} (id, label) values (:1, :2)"),
            &rows,
        )
        .await
        .unwrap_err();
    let count: i64 = conn
        .query_one(&format!("select count(*) from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(error.code(), Some("ORA-00001"));
    assert_eq!(error.as_database().unwrap().row_offset, Some(1));
    assert!(error.is_connection_usable());
    assert_eq!(count, 1);
}

#[tokio::test]
async fn should_acceptNullFirst_when_laterRowsHaveValues() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("MANYNULL").to_uppercase();
    conn.execute(
        &format!("create table {name} (id number, amount number)"),
        &[],
    )
    .await
    .unwrap();
    let rows: [&[relate_oracle::Param<'_>]; 3] =
        [&[&1, &None::<i64>], &[&2, &250_i64], &[&3, &None::<i64>]];

    let outcome = conn
        .execute_many(&format!("insert into {name} values (:1, :2)"), &rows)
        .await
        .unwrap();
    let total: i64 = conn
        .query_one(&format!("select nvl(sum(amount), 0) from {name}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(outcome.total_rows(), 3);
    assert_eq!(total, 250);
}

#[tokio::test]
async fn should_refuseBatch_when_statementIsQuery() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let rows: [&[relate_oracle::Param<'_>]; 1] = [&[&1]];

    let error = conn
        .execute_many("select :1 from dual", &rows)
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Unsupported);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[tokio::test]
async fn should_returnValuesPerRow_when_batchUsesReturningInto() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANYRET").await;
    let out = Out::number();
    let label = Out::varchar(50);
    let rows: [&[relate_oracle::Param<'_>]; 3] = [
        &[&1, &"a", &out, &label],
        &[&2, &"b", &out, &label],
        &[&3, &"c", &out, &label],
    ];

    let outcome = conn
        .execute_many(&format!("insert into {name} (id, label) values (:1, :2) returning id * 10, upper(label) into :3, :4"), &rows)
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(outcome.returned.len(), 3);
    let ids: Vec<i64> = outcome
        .returned
        .iter()
        .map(|rows| rows[0].get(0).unwrap())
        .collect();
    let labels: Vec<String> = outcome
        .returned
        .iter()
        .map(|rows| rows[0].get(1).unwrap())
        .collect();
    assert_eq!(ids, vec![10, 20, 30]);
    assert_eq!(labels, vec!["A", "B", "C"]);
}

#[tokio::test]
async fn should_returnValuesForSucceededRows_when_batchErrorsEnabled() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = table(&mut conn, "MANYRETERR").await;
    let out = Out::number();
    let rows: [&[relate_oracle::Param<'_>]; 3] =
        [&[&1, &"a", &out], &[&1, &"dup", &out], &[&2, &"b", &out]];

    let outcome = conn
        .execute_many(
            &format!("insert into {name} (id, label) values (:1, :2) returning id into :3"),
            &rows,
        )
        .batch_errors(true)
        .await
        .unwrap();
    drop_table(&mut conn, &name).await;

    assert_eq!(outcome.errors.len(), 1);
    assert_eq!(outcome.errors[0].offset, 1);
    assert_eq!(outcome.returned.len(), 3);
    assert_eq!(outcome.returned[0][0].get::<i64>(0).unwrap(), 1);
    assert!(outcome.returned[1].is_empty());
    assert_eq!(outcome.returned[2][0].get::<i64>(0).unwrap(), 2);
}
