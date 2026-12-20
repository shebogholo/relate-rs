#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod common;

#[tokio::test]
async fn should_runQuery_when_connected() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("select 1 + 1, 'hello' from dual", &[])
        .await
        .unwrap();

    assert_eq!(row.get::<i64>(0).unwrap(), 2);
    assert_eq!(row.get::<String>(1).unwrap(), "hello");
    println!("server version {:?}", conn.server_version());
}
