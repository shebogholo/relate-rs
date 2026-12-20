use relate_common::{Decimal, Interval};

use crate::types::{Column, Float, FromSql, OracleType, Timestamp, Value, decode_urowid};

pub fn decode_value(ora_type: u8, csfrm: u8, raw: &[u8]) {
    let column = Column {
        name: "FUZZ".to_owned(),
        oracle_type: OracleType::from_wire(ora_type, csfrm),
        precision: 0,
        scale: 0,
        max_size: 0,
        is_nullable: true,
    };
    let bytes = raw;
    let raw = Some(raw);
    let _ = Value::from_sql(&column, raw);
    let _ = Decimal::from_sql(&column, raw);
    let _ = i128::from_sql(&column, raw);
    let _ = u8::from_sql(&column, raw);
    let _ = Float::from_sql(&column, raw);
    let _ = f32::from_sql(&column, raw);
    let _ = bool::from_sql(&column, raw);
    let _ = String::from_sql(&column, raw);
    let _ = Timestamp::from_sql(&column, raw);
    let _ = Interval::from_sql(&column, raw);
    let _ = decode_urowid(bytes);
}
