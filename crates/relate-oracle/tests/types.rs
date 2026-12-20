#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{Decimal, ErrorKind, Interval};
use relate_oracle::{Float, NString, OracleType, Timestamp, Value};

fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[tokio::test]
async fn should_decodeNumberExactly_when_valueHasManyDigits() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select 12345678901234567890123456789012345678, -0.000000000000000000000000000000000001, \
             123.4500, 1e125, -1e-130, 0 from dual",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(
        row.get::<Decimal>(0).unwrap(),
        dec("12345678901234567890123456789012345678")
    );
    assert_eq!(
        row.get::<i128>(0).unwrap(),
        12_345_678_901_234_567_890_123_456_789_012_345_678
    );
    assert_eq!(row.get::<Decimal>(1).unwrap(), dec("-1e-36"));
    assert_eq!(row.get::<Decimal>(2).unwrap().to_string(), "123.45");
    assert_eq!(row.get::<Decimal>(3).unwrap(), dec("1e125"));
    assert_eq!(row.get::<Decimal>(4).unwrap(), dec("-1e-130"));
    assert_eq!(row.get::<i64>(5).unwrap(), 0);
}

#[tokio::test]
async fn should_refuseLossyDecode_when_typeTooSmall() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("select 300, 1.5, -1, 2.5 from dual", &[])
        .await
        .unwrap();

    assert_eq!(row.get::<u8>(0).unwrap_err().kind(), ErrorKind::Decode);
    assert_eq!(row.get::<i64>(1).unwrap_err().kind(), ErrorKind::Decode);
    assert_eq!(row.get::<u32>(2).unwrap_err().kind(), ErrorKind::Decode);
    assert!(row.get::<f64>(3).is_err());
    assert_eq!(row.get::<Float>(3).unwrap(), Float(2.5));
    assert_eq!(row.get::<i16>(0).unwrap(), 300);
}

#[tokio::test]
async fn should_roundTripBinds_when_selectedBack() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let decimal = dec("-98765432109876543210.0123456789");
    let timestamp = Timestamp::new(2026, 12, 20, 23, 59, 58, 123_456_789);
    let bytes = vec![0u8, 1, 2, 254, 255];

    let row = conn
        .query_one(
            "select :1, :2, :3, :4, :5, :6, :7, :8 from dual",
            &[
                &42i64,
                &decimal,
                &"héllo wörld",
                &1.25f64,
                &0.5f32,
                &timestamp,
                &bytes,
                &u64::MAX,
            ],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<i64>(0).unwrap(), 42);
    assert_eq!(row.get::<Decimal>(1).unwrap(), decimal);
    assert_eq!(row.get::<String>(2).unwrap(), "héllo wörld");
    assert_eq!(row.get::<f64>(3).unwrap(), 1.25);
    assert_eq!(row.get::<f32>(4).unwrap(), 0.5);
    assert_eq!(row.get::<Timestamp>(5).unwrap(), timestamp);
    assert_eq!(row.get::<Vec<u8>>(6).unwrap(), bytes);
    assert_eq!(row.get::<u64>(7).unwrap(), u64::MAX);
}

#[tokio::test]
async fn should_handleNulls_when_bindingAndFetching() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let missing: Option<i32> = None;

    let row = conn
        .query_one(
            "select :1, cast(null as number), 'x' from dual",
            &[&missing],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<Option<String>>(0).unwrap(), None);
    assert_eq!(row.get::<Option<i64>>(1).unwrap(), None);
    assert_eq!(row.get::<i64>(1).unwrap_err().kind(), ErrorKind::Decode);
    assert_eq!(row.get::<Value>(1).unwrap(), Value::Null);
    assert_eq!(row.get::<Option<String>>(2).unwrap().as_deref(), Some("x"));
}

#[tokio::test]
async fn should_decodeTemporalTypes_when_timeZonesPresent() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select date '2024-02-29', timestamp '2024-02-29 13:14:15.123456789', \
             timestamp '2024-02-29 13:14:15.5 -05:30', interval '3 04:05:06.789' day to second, \
             interval '-2-3' year to month, timestamp '2024-01-01 00:00:00 Europe/Paris' from dual",
            &[],
        )
        .await
        .unwrap();

    assert_eq!(
        row.get::<Timestamp>(0).unwrap(),
        Timestamp::new(2024, 2, 29, 0, 0, 0, 0)
    );
    assert_eq!(
        row.get::<Timestamp>(1).unwrap(),
        Timestamp::new(2024, 2, 29, 13, 14, 15, 123_456_789)
    );
    let with_zone = row.get::<Timestamp>(2).unwrap();
    assert_eq!(with_zone.offset_minutes(), Some(-330));
    assert_eq!((with_zone.hour, with_zone.minute), (13, 14));
    let utc = with_zone.to_utc().unwrap();
    assert_eq!((utc.hour, utc.minute), (18, 44));
    assert_eq!(
        row.get::<Interval>(3).unwrap(),
        Interval::new(
            0,
            3,
            ((4 * 3600 + 5 * 60 + 6) * 1_000_000_000) + 789_000_000
        )
    );
    assert_eq!(row.get::<Interval>(4).unwrap(), Interval::new(-27, 0, 0));
    let region = row.get::<Timestamp>(5).unwrap();
    assert!(matches!(
        region.time_zone,
        Some(relate_oracle::TimeZone::Region(_))
    ));
    assert_eq!(
        (region.year, region.month, region.day, region.hour),
        (2023, 12, 31, 23)
    );
}

#[tokio::test]
async fn should_roundTripIntervalsAndOffsets_when_bound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let ds = Interval::new(0, -1, -3_600_000_000_123);
    let ym = Interval::new(14, 0, 0);
    let zoned = Timestamp::new(2025, 6, 1, 12, 0, 0, 0).with_offset_minutes(120);

    let row = conn
        .query_one("select :1, :2, :3 from dual", &[&ds, &ym, &zoned])
        .await
        .unwrap();

    assert_eq!(row.get::<Interval>(0).unwrap(), ds);
    assert_eq!(row.get::<Interval>(1).unwrap(), ym);
    assert_eq!(row.get::<Timestamp>(2).unwrap(), zoned);
}

#[tokio::test]
async fn should_handleNationalAndBinaryTypes_when_fetched() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select n'Ünïcødé ✓', :1, hextoraw('DEADBEEF'), cast('pad' as char(6)), rowid from dual",
            &[&NString("ñandú 🦤".to_owned())],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<String>(0).unwrap(), "Ünïcødé ✓");
    assert_eq!(row.get::<String>(1).unwrap(), "ñandú 🦤");
    assert_eq!(row.get::<Vec<u8>>(2).unwrap(), vec![0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(row.get::<String>(3).unwrap(), "pad   ");
    assert_eq!(row.get::<String>(4).unwrap().len(), 18);
    assert_eq!(row.columns()[0].oracle_type(), OracleType::NChar);
}

#[tokio::test]
async fn should_fetchLobsInline_when_queryReturnsClobAndBlob() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_lob");
    conn.execute(
        &format!("create table {table} (id number, c clob, b blob, n nclob)"),
        &[],
    )
    .await
    .unwrap();
    let large_text = "lob-".repeat(20_000);
    let large_bytes: Vec<u8> = (0..100_000u32).map(|value| (value % 251) as u8).collect();
    conn.execute(
        &format!("insert into {table} values (1, :1, :2, :3)"),
        &[
            &large_text,
            &large_bytes,
            &NString("national lob".to_owned()),
        ],
    )
    .await
    .unwrap();
    conn.execute(
        &format!("insert into {table} values (2, null, null, null)"),
        &[],
    )
    .await
    .unwrap();

    for _ in 0..2 {
        let rows = conn
            .query(&format!("select id, c, b, n from {table} order by id"), &[])
            .await
            .unwrap();

        assert_eq!(rows.len(), 2);
        let fetched = rows[0].get::<String>(1).unwrap();
        assert_eq!(fetched.len(), large_text.len(), "CLOB length");
        assert_eq!(fetched, large_text);
        assert_eq!(rows[0].get::<Vec<u8>>(2).unwrap(), large_bytes);
        assert_eq!(rows[0].get::<String>(3).unwrap(), "national lob");
        assert_eq!(rows[1].get::<Option<String>>(1).unwrap(), None);
        assert_eq!(rows[1].get::<Option<Vec<u8>>>(2).unwrap(), None);
        assert_eq!(rows[0].columns()[1].oracle_type(), OracleType::Clob);
    }
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}

#[tokio::test]
async fn should_roundTripBoolean_when_serverSupportsIt() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let Some(version) = conn.server_version() else {
        return;
    };
    if version.major < 23 {
        return;
    }

    let row = conn
        .query_one("select :1, :2, true from dual", &[&true, &false])
        .await
        .unwrap();

    assert!(row.get::<bool>(0).unwrap());
    assert!(!row.get::<bool>(1).unwrap());
    assert!(row.get::<bool>(2).unwrap());
}

#[tokio::test]
async fn should_bindLongStrings_when_largerThanVarcharLimit() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("rel_long");
    conn.execute(
        &format!("create table {table} (a varchar2(10), c clob, z varchar2(10))"),
        &[],
    )
    .await
    .unwrap();
    let text = "z".repeat(50_000);

    let inserted = conn
        .execute(
            &format!("insert into {table} values (:1, :2, :3)"),
            &[&"first", &text, &"last"],
        )
        .await
        .unwrap();

    assert_eq!(inserted, 1);
    let row = conn
        .query_one(&format!("select a, length(c), z from {table}"), &[])
        .await
        .unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), "first");
    assert_eq!(row.get::<i64>(1).unwrap(), 50_000);
    assert_eq!(row.get::<String>(2).unwrap(), "last");
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();
}
