#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::ConnectionState;
use relate_oracle::Vector;

#[tokio::test]
async fn should_decodeVectors_when_columnIsVector() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    if !common::is_at_least(&conn, 23, "VECTOR") {
        return;
    }

    let row = conn
        .query_one(
            "select to_vector('[1.5, -2, 3]', 3, float32), to_vector('[0.25, 4]', 2, float64), to_vector('[1, -1, 127]', 3, int8) from dual",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<Vec<f32>>(0).unwrap(), vec![1.5, -2.0, 3.0]);
    assert_eq!(row.get::<Vec<f64>>(1).unwrap(), vec![0.25, 4.0]);
    assert_eq!(row.get::<Vec<i8>>(2).unwrap(), vec![1, -1, 127]);
    assert_eq!(
        row.get::<Vector>(2).unwrap(),
        Vector::Int8(vec![1, -1, 127])
    );
    assert!(row.get::<Vec<i8>>(0).is_err());
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_bindBooleans_when_serverSupportsThem() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    if !common::is_at_least(&conn, 23, "BOOLEAN") {
        return;
    }

    let row = conn
        .query_one("select :1, :2, not :1 from dual", &[&true, &false, &true])
        .await
        .unwrap();

    assert!(row.get::<bool>(0).unwrap());
    assert!(!row.get::<bool>(1).unwrap());
    assert!(!row.get::<bool>(2).unwrap());
}

#[tokio::test]
async fn should_keepConnection_when_jsonColumnFetchedWithoutFeature() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let rows = conn
        .query("select json('{\"a\":1}') as doc, 5 as n from dual", &[])
        .await
        .unwrap();

    assert_eq!(rows[0].get::<i64>("N").unwrap(), 5);
    assert!(rows[0].get::<String>("DOC").is_err());
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[cfg(feature = "serde-json")]
#[tokio::test]
async fn should_decodeJson_when_columnHoldsOson() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("JDOC").to_uppercase();
    conn.execute(&format!("create table {name} (id number, doc json)"), &[])
        .await
        .unwrap();
    conn.execute(
        &format!(
            "insert into {name} values (1, json('{{\"name\":\"Rex\",\"age\":7,\"weight\":12.5,\"tags\":[\"dog\",true,null],\"nested\":{{\"deep\":[1,2,{{\"x\":\"y\"}}]}},\"big\":12345678901234567890}}'))"
        ),
        &[],
    )
    .await
    .unwrap();

    let row = conn
        .query_one(&format!("select doc from {name}"), &[])
        .await
        .unwrap();
    let doc: serde_json::Value = row.get(0).unwrap();
    let scalar: serde_json::Value = conn
        .query_one("select json_scalar(42) from dual", &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(
        doc,
        serde_json::json!({
            "name": "Rex",
            "age": 7,
            "weight": 12.5,
            "tags": ["dog", true, null],
            "nested": {"deep": [1, 2, {"x": "y"}]},
            "big": 12345678901234567890u64
        })
    );
    assert_eq!(scalar, serde_json::json!(42));
}

#[cfg(feature = "serde-json")]
#[tokio::test]
async fn should_refuseLossyNumber_when_jsonNumberHasTooManyDigits() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select json('{\"amount\":1234567890.12345678901234567}') from dual",
            &[],
        )
        .await
        .unwrap();
    let error = row.get::<serde_json::Value>(0).unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Decode);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[cfg(feature = "uuid")]
#[tokio::test]
async fn should_roundTripUuid_when_storedAsRaw16() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let id = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);

    let row = conn
        .query_one("select :1, rawtohex(:1) from dual", &[&id, &id])
        .await
        .unwrap();

    assert_eq!(row.get::<uuid::Uuid>(0).unwrap(), id);
    assert_eq!(
        row.get::<String>(1).unwrap(),
        "0123456789ABCDEF0123456789ABCDEF"
    );
}

#[cfg(feature = "serde-json")]
#[tokio::test]
async fn should_storeBoundJson_when_valueIsNested() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("JBIND").to_uppercase();
    conn.execute(&format!("create table {name} (id number, doc json)"), &[])
        .await
        .unwrap();
    let doc = serde_json::json!({
        "name": "Rex 🦀",
        "amount": 12345678901234567890u64,
        "ratio": 0.1,
        "tags": ["a", {"nested": [1, 2, null]}, false],
        "long": "x".repeat(70_000)
    });

    conn.execute(&format!("insert into {name} values (1, :1)"), &[&doc])
        .await
        .unwrap();
    let row = conn
        .query_one(&format!("select doc, json_value(doc, '$.name'), json_value(doc, '$.amount' returning number) from {name}"), &[])
        .await
        .unwrap();
    let scalar: serde_json::Value = conn
        .query_one("select :1 from dual", &[&serde_json::json!("just text")])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(row.get::<serde_json::Value>(0).unwrap(), doc);
    assert_eq!(row.get::<String>(1).unwrap(), "Rex 🦀");
    assert_eq!(row.get::<u64>(2).unwrap(), 12345678901234567890);
    assert_eq!(scalar, serde_json::json!("just text"));
}

#[tokio::test]
async fn should_storeBoundVectors_when_eachFormatIsBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = common::unique_name("VBIND").to_uppercase();
    conn.execute(
        &format!(
            "create table {name} (f32 vector(3, float32), f64 vector(2, float64), i8 vector(3, int8), sp vector(8, float32, sparse))"
        ),
        &[],
    )
    .await
    .unwrap();
    let sparse = relate_oracle::SparseVector {
        dimensions: 8,
        indices: vec![1, 6],
        values: Vector::Float32(vec![2.5, -1.0]),
    };

    conn.execute(
        &format!("insert into {name} values (:1, :2, :3, :4)"),
        &[
            &vec![1.5f32, -2.0, 3.0],
            &vec![0.25f64, 4.0],
            &vec![1i8, -1, 127],
            &sparse,
        ],
    )
    .await
    .unwrap();
    let row = conn
        .query_one(
            &format!("select f32, f64, i8, sp, vector_distance(f32, :1, euclidean) from {name}"),
            &[&vec![1.5f32, -2.0, 3.0]],
        )
        .await
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(row.get::<Vec<f32>>(0).unwrap(), vec![1.5, -2.0, 3.0]);
    assert_eq!(row.get::<Vec<f64>>(1).unwrap(), vec![0.25, 4.0]);
    assert_eq!(row.get::<Vec<i8>>(2).unwrap(), vec![1, -1, 127]);
    assert_eq!(row.get::<relate_oracle::SparseVector>(3).unwrap(), sparse);
    assert_eq!(row.get::<f64>(4).unwrap(), 0.0);
}
