#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::ConnectionState;
use relate_oracle::Row;

fn n(row: Option<Row>) -> Option<i64> {
    row.map(|row| row.get::<i64>(0).unwrap())
}

#[tokio::test]
async fn should_moveFreely_when_cursorIsScrollable() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let mut cursor = conn
        .query_scrollable(
            "select level * :1 as v from dual connect by level <= 10",
            &[&10],
        )
        .await
        .unwrap();
    let last = n(cursor.last().await.unwrap());
    let last_position = cursor.position();
    let first = n(cursor.first().await.unwrap());
    let fifth = n(cursor.absolute(5).await.unwrap());
    let seventh = n(cursor.relative(2).await.unwrap());
    let sixth = n(cursor.prior().await.unwrap());
    let next = n(cursor.next().await.unwrap());
    let past_end = n(cursor.absolute(11).await.unwrap());
    let before_start = n(cursor.relative(-100).await.unwrap());
    let again_first = n(cursor.next().await.unwrap());
    drop(cursor);

    assert_eq!(last, Some(100));
    assert_eq!(last_position, 10);
    assert_eq!(first, Some(10));
    assert_eq!(fifth, Some(50));
    assert_eq!(seventh, Some(70));
    assert_eq!(sixth, Some(60));
    assert_eq!(next, Some(70));
    assert_eq!(past_end, None);
    assert_eq!(before_start, None);
    assert_eq!(again_first, Some(10));
    assert_eq!(conn.state(), ConnectionState::Ready);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[tokio::test]
async fn should_returnNothing_when_scrollableQueryIsEmpty() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let mut cursor = conn
        .query_scrollable("select 1 from dual where 1 = 0", &[])
        .await
        .unwrap();

    assert_eq!(n(cursor.first().await.unwrap()), None);
    assert_eq!(n(cursor.last().await.unwrap()), None);
    assert_eq!(cursor.position(), 0);
}

#[tokio::test]
async fn should_refuseScrollableCursor_when_queryHasLobColumn() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .query_scrollable("select to_clob('x') from dual", &[])
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Unsupported);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}
