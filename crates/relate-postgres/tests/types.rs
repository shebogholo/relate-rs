#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

#[cfg(feature = "chrono")]
#[tokio::test]
async fn should_roundTripChronoTypes_when_bound() {
    use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let timestamp = NaiveDate::from_ymd_opt(1999, 12, 31)
        .unwrap()
        .and_hms_micro_opt(23, 59, 59, 999_999)
        .unwrap();
    let instant: DateTime<Utc> = timestamp.and_utc();

    let row = conn
        .query_one(
            "SELECT $1::timestamp, $2::timestamptz, $3::date, $4::time, '2024-02-29 12:00:00+03'::timestamptz",
            &[&timestamp, &instant, &timestamp.date(), &timestamp.time()],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<NaiveDateTime>(0).unwrap(), timestamp);
    assert_eq!(row.get::<DateTime<Utc>>(1).unwrap(), instant);
    assert_eq!(row.get::<NaiveDate>(2).unwrap(), timestamp.date());
    assert_eq!(row.get::<NaiveTime>(3).unwrap(), timestamp.time());
    let with_offset = row.get::<DateTime<FixedOffset>>(4).unwrap();
    assert_eq!(with_offset.to_rfc3339(), "2024-02-29T09:00:00+00:00");
}

#[cfg(feature = "time")]
#[tokio::test]
async fn should_roundTripTimeCrateTypes_when_bound() {
    use time::macros::datetime;
    use time::{Date, OffsetDateTime, PrimitiveDateTime, Time};
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let timestamp: PrimitiveDateTime = datetime!(2038-01-19 03:14:07.123456);
    let instant: OffsetDateTime = timestamp.assume_utc();

    let row = conn
        .query_one(
            "SELECT $1::timestamp, $2::timestamptz, $3::date, $4::time",
            &[&timestamp, &instant, &timestamp.date(), &timestamp.time()],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<PrimitiveDateTime>(0).unwrap(), timestamp);
    assert_eq!(row.get::<OffsetDateTime>(1).unwrap(), instant);
    assert_eq!(row.get::<Date>(2).unwrap(), timestamp.date());
    assert_eq!(row.get::<Time>(3).unwrap(), timestamp.time());
}

#[cfg(feature = "uuid")]
#[tokio::test]
async fn should_roundTripUuid_when_bound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let id = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);

    let row = conn
        .query_one("SELECT $1::uuid, $1::uuid::text", &[&id])
        .await
        .unwrap();

    assert_eq!(row.get::<uuid::Uuid>(0).unwrap(), id);
    assert_eq!(row.get::<String>(1).unwrap(), id.to_string());
}

#[cfg(feature = "serde-json")]
#[tokio::test]
async fn should_roundTripJson_when_boundAsJsonAndJsonb() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let document =
        serde_json::json!({"name": "Rex", "tags": ["dog", 1, null], "nested": {"ok": true}});

    let row = conn
        .query_one(
            "SELECT $1::json, $2::jsonb, $2::jsonb ->> 'name'",
            &[&document, &document],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<serde_json::Value>(0).unwrap(), document);
    assert_eq!(row.get::<serde_json::Value>(1).unwrap(), document);
    assert_eq!(row.get::<String>(2).unwrap(), "Rex");
}

#[cfg(feature = "rust-decimal")]
#[tokio::test]
async fn should_roundTripRustDecimal_when_bound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let amount: rust_decimal::Decimal = "12345.6789".parse().unwrap();

    let row = conn
        .query_one("SELECT $1::numeric, 1e40::numeric", &[&amount])
        .await
        .unwrap();

    assert_eq!(row.get::<rust_decimal::Decimal>(0).unwrap(), amount);
    assert!(row.get::<rust_decimal::Decimal>(1).is_err());
}
