#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{ConnectionState, Decimal};
use relate_oracle::{Connection, ObjectImage, ObjectValue, Timestamp};

struct Types {
    point: String,
    shape: String,
    numbers: String,
    points: String,
}

async fn create_types(conn: &mut Connection) -> Types {
    let base = common::unique_name("RT").to_uppercase();
    let types = Types {
        point: format!("{base}_P"),
        shape: format!("{base}_S"),
        numbers: format!("{base}_N"),
        points: format!("{base}_L"),
    };
    for ddl in [
        format!(
            "create or replace type {} as object (x number, y binary_double, label varchar2(20), seen_on date)",
            types.point
        ),
        format!(
            "create or replace type {} as varray(10) of number",
            types.numbers
        ),
        format!(
            "create or replace type {} as table of {}",
            types.points, types.point
        ),
        format!(
            "create or replace type {} as object (name nvarchar2(30), origin {}, corners {}, sizes {}, doc xmltype)",
            types.shape, types.point, types.points, types.numbers
        ),
    ] {
        conn.execute(&ddl, &[]).await.unwrap();
    }
    types
}

async fn drop_types(conn: &mut Connection, types: &Types) {
    for name in [&types.shape, &types.points, &types.numbers, &types.point] {
        conn.execute(&format!("drop type {name} force"), &[])
            .await
            .unwrap();
    }
}

fn number(value: &ObjectValue) -> i64 {
    match value {
        ObjectValue::Number(decimal) => i64::try_from(decimal).unwrap(),
        other => panic!("expected a number, got {other:?}"),
    }
}

#[tokio::test]
async fn should_decodeNestedObjectsAndCollections_when_columnIsObject() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let types = create_types(&mut conn).await;
    let sql = format!(
        "select {s}(n'ünïcode', {p}(1, 2.5, 'origin', date '2024-02-29'), {l}({p}(3, 4, 'a', null), null), {n}(5, null, 7), xmltype('<r>ok</r>')) as shape from dual",
        s = types.shape,
        p = types.point,
        l = types.points,
        n = types.numbers
    );

    let row = conn.query_one(&sql, &[]).await.unwrap();
    let image: ObjectImage = row.get("SHAPE").unwrap();
    let shape = conn.decode_object(&image).await.unwrap();
    let empty = conn
        .query_one(
            &format!("select cast(null as {}) from dual", types.point),
            &[],
        )
        .await
        .unwrap();
    let nothing: Option<ObjectImage> = empty.get(0).unwrap();
    drop_types(&mut conn, &types).await;

    assert_eq!(image.type_name(), format!("RELATE.{}", types.shape));
    assert_eq!(
        shape.attribute("NAME"),
        Some(&ObjectValue::Text("ünïcode".into()))
    );
    let origin = shape.attribute("ORIGIN").unwrap();
    assert_eq!(number(origin.attribute("X").unwrap()), 1);
    assert_eq!(origin.attribute("Y"), Some(&ObjectValue::Float(2.5)));
    assert_eq!(
        origin.attribute("LABEL"),
        Some(&ObjectValue::Text("origin".into()))
    );
    assert_eq!(
        origin.attribute("SEEN_ON"),
        Some(&ObjectValue::Timestamp(Timestamp::new(
            2024, 2, 29, 0, 0, 0, 0
        )))
    );
    let corners = shape.attribute("CORNERS").unwrap().elements().unwrap();
    assert_eq!(corners.len(), 2);
    assert_eq!(number(corners[0].attribute("X").unwrap()), 3);
    assert_eq!(corners[0].attribute("SEEN_ON"), Some(&ObjectValue::Null));
    assert_eq!(corners[1], ObjectValue::Null);
    let sizes = shape.attribute("SIZES").unwrap().elements().unwrap();
    assert_eq!(
        sizes,
        &[
            ObjectValue::Number(Decimal::from(5)),
            ObjectValue::Null,
            ObjectValue::Number(Decimal::from(7))
        ]
    );
    assert!(
        matches!(shape.attribute("DOC"), Some(ObjectValue::Xml(text)) if text.contains("<r>ok</r>"))
    );
    assert!(nothing.is_none());
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_decodeCollectionColumn_when_queryReturnsVarray() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let types = create_types(&mut conn).await;

    let row = conn
        .query_one(&format!("select {}(1, 2, 3) from dual", types.numbers), &[])
        .await
        .unwrap();
    let value = conn
        .decode_object(&row.get::<ObjectImage>(0).unwrap())
        .await
        .unwrap();
    drop_types(&mut conn, &types).await;

    let numbers: Vec<i64> = value.elements().unwrap().iter().map(number).collect();
    assert_eq!(numbers, vec![1, 2, 3]);
}
