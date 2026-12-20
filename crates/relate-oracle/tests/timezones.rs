#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_oracle::Timestamp;

#[tokio::test]
async fn should_storeLocalWallTime_when_offsetGiven() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cases = [
        (
            Timestamp::new(2024, 1, 1, 0, 15, 0, 0).with_offset_minutes(-330),
            "2024-01-01 05:45:00",
        ),
        (
            Timestamp::new(2024, 1, 1, 0, 15, 0, 0).with_offset_minutes(840),
            "2023-12-31 10:15:00",
        ),
        (
            Timestamp::new(2024, 7, 4, 12, 0, 0, 0).with_offset_minutes(0),
            "2024-07-04 12:00:00",
        ),
    ];

    for (local, expected_utc) in cases {
        let row = conn
            .query_one(
                "select to_char(sys_extract_utc(:1), 'YYYY-MM-DD HH24:MI:SS'), :2 from dual",
                &[&local, &local],
            )
            .await
            .unwrap();

        assert_eq!(row.get::<String>(0).unwrap(), expected_utc, "{local}");
        let back: Timestamp = row.get(1).unwrap();
        assert_eq!(back, local);
    }
}

#[tokio::test]
async fn should_decodeServerLiteral_when_offsetIsNegativeHalfHour() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select timestamp '2024-03-10 08:30:00.5 -05:30' from dual",
            &[],
        )
        .await
        .unwrap();
    let value: Timestamp = row.get(0).unwrap();

    assert_eq!(
        value,
        Timestamp::new(2024, 3, 10, 8, 30, 0, 500_000_000).with_offset_minutes(-330)
    );
    assert_eq!(value.to_string(), "2024-03-10 08:30:00.500000000 -05:30");
}

#[cfg(feature = "chrono")]
#[tokio::test]
async fn should_roundTripChronoOffsets_when_boundAndFetched() {
    use chrono::{DateTime, FixedOffset, TimeZone, Utc};
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let kolkata = FixedOffset::east_opt(330 * 60).unwrap();
    let local = kolkata.with_ymd_and_hms(2024, 1, 1, 0, 15, 0).unwrap();

    let row = conn
        .query_one("select :1 from dual", &[&local])
        .await
        .unwrap();
    let fixed: DateTime<FixedOffset> = row.get(0).unwrap();
    let utc: DateTime<Utc> = row.get(0).unwrap();

    assert_eq!(fixed, local);
    assert_eq!(fixed.offset(), local.offset());
    assert_eq!(utc, local.with_timezone(&Utc));
}

#[cfg(feature = "chrono")]
#[tokio::test]
async fn should_refuseOffset_when_notWholeMinutes() {
    use chrono::{FixedOffset, TimeZone};
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let odd = FixedOffset::east_opt(330 * 60 + 30).unwrap();
    let value = odd.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();

    let error = conn
        .query("select :1 from dual", &[&value])
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_common::ErrorKind::Encode);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[cfg(feature = "time")]
#[tokio::test]
async fn should_roundTripTimeCrateOffsets_when_boundAndFetched() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let offset = time::UtcOffset::from_hms(14, 0, 0).unwrap();
    let local = time::PrimitiveDateTime::new(
        time::Date::from_calendar_date(2024, time::Month::January, 1).unwrap(),
        time::Time::from_hms(0, 15, 0).unwrap(),
    )
    .assume_offset(offset);

    let row = conn
        .query_one("select :1 from dual", &[&local])
        .await
        .unwrap();
    let back: time::OffsetDateTime = row.get(0).unwrap();

    assert_eq!(back, local);
    assert_eq!(back.offset(), local.offset());
}
