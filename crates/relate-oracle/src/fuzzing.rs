use relate_common::{Decimal, Interval};

use crate::proto::cursor::decode_handle;
use crate::proto::lob::decode_locator;
use crate::types::{
    Column, Float, FromSql, OracleType, Timestamp, Value, Vector, decode_urowid, decode_vector,
};

pub fn decode_value(ora_type: u8, csfrm: u8, raw: &[u8]) {
    let column = Column {
        name: "FUZZ".to_owned(),
        oracle_type: OracleType::from_wire(ora_type, csfrm),
        precision: 0,
        scale: 0,
        max_size: 0,
        is_nullable: true,
        is_locator: false,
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
    let _ = Vector::from_sql(&column, raw);
    let _ = Vec::<f64>::from_sql(&column, raw);
    let _ = decode_vector(bytes);
    let _ = decode_locator(bytes);
    let _ = decode_handle(bytes);
    #[cfg(feature = "serde-json")]
    let _ = serde_json::Value::from_sql(&column, raw);
}
