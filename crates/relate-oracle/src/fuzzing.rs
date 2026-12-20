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
        type_name: None,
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

pub fn decode_object_image(raw: &[u8]) {
    use crate::types::{AttributeKind, ObjectType, ScalarKind, TypeCatalog, decode_object};
    let mut catalog = TypeCatalog::new();
    catalog.insert(
        "F.POINT".to_owned(),
        ObjectType::Object {
            attributes: vec![
                ("X".to_owned(), AttributeKind::Scalar(ScalarKind::Number)),
                (
                    "NAME".to_owned(),
                    AttributeKind::Scalar(ScalarKind::NationalText),
                ),
                (
                    "AT".to_owned(),
                    AttributeKind::Scalar(ScalarKind::Timestamp),
                ),
                (
                    "DOC".to_owned(),
                    AttributeKind::Named("SYS.XMLTYPE".to_owned()),
                ),
                (
                    "NEXT".to_owned(),
                    AttributeKind::Named("F.POINTS".to_owned()),
                ),
            ],
        },
    );
    catalog.insert(
        "F.POINTS".to_owned(),
        ObjectType::Collection {
            is_index_table: false,
            element: AttributeKind::Named("F.POINT".to_owned()),
        },
    );
    let _ = decode_object(raw, "F.POINT", &catalog);
    let _ = decode_object(raw, "F.POINTS", &catalog);
}

#[cfg(feature = "serde-json")]
pub fn round_trip_json(raw: &[u8]) {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw)
        && let Ok(image) = crate::types::encode_oson(&value)
    {
        let decoded = serde_json::Value::from_sql(&json_column(), Some(&image));
        assert!(
            decoded.is_ok(),
            "OSON produced by the encoder did not decode: {decoded:?}"
        );
    }
}

#[cfg(feature = "serde-json")]
fn json_column() -> Column {
    Column {
        name: "J".to_owned(),
        oracle_type: OracleType::Json,
        precision: 0,
        scale: 0,
        max_size: 0,
        is_nullable: true,
        is_locator: false,
        type_name: None,
    }
}
