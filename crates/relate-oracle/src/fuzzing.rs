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

pub(crate) const FUZZ_OBJECT_TYPES: [&str; 6] = [
    "F.POINT",
    "F.POINTS",
    "F.BASES",
    "F.MAP",
    "F.KEYED",
    "F.DERIVED",
];
const FUZZ_DERIVED_OID: [u8; 16] = [7; 16];

pub(crate) fn fuzz_catalog() -> crate::types::TypeCatalog {
    use crate::types::{AttributeKind, CollectionKind, ObjectType, ScalarKind, TypeCatalog};
    let scalar = |name: &str, kind: ScalarKind| (name.to_owned(), AttributeKind::Scalar(kind));
    let named =
        |name: &str, type_name: &str| (name.to_owned(), AttributeKind::Named(type_name.to_owned()));
    let collection = |kind: CollectionKind, element: &str| ObjectType::Collection {
        kind,
        element: AttributeKind::Named(element.to_owned()),
    };
    let mut catalog = TypeCatalog::new();
    catalog.insert(
        "F.POINT".to_owned(),
        ObjectType::Object {
            attributes: vec![
                scalar("X", ScalarKind::Number),
                scalar("NAME", ScalarKind::NationalText),
                scalar("AT", ScalarKind::Timestamp),
                named("DOC", "SYS.XMLTYPE"),
                named("NEXT", "F.POINTS"),
                scalar("N", ScalarKind::Integer),
                scalar("FLAG", ScalarKind::Boolean),
                scalar("BYTES", ScalarKind::Raw),
                scalar("RATIO", ScalarKind::BinaryDouble),
                scalar("SPAN", ScalarKind::IntervalDs),
                scalar("ZONED", ScalarKind::TimestampTz),
                named("BASE", "F.BASE"),
            ],
        },
    );
    catalog.insert(
        "F.POINTS".to_owned(),
        collection(CollectionKind::NestedTable, "F.POINT"),
    );
    catalog.insert(
        "F.BASE".to_owned(),
        ObjectType::Object {
            attributes: vec![
                scalar("X", ScalarKind::Number),
                scalar("L", ScalarKind::Text),
            ],
        },
    );
    catalog.insert(
        "F.DERIVED".to_owned(),
        ObjectType::Object {
            attributes: vec![
                scalar("X", ScalarKind::Number),
                scalar("L", ScalarKind::Text),
                scalar("Z", ScalarKind::Date),
            ],
        },
    );
    catalog.insert(
        "F.BASES".to_owned(),
        collection(CollectionKind::Varray, "F.BASE"),
    );
    catalog.insert(
        "F.MAP".to_owned(),
        ObjectType::Collection {
            kind: CollectionKind::IndexTable,
            element: AttributeKind::Scalar(ScalarKind::Text),
        },
    );
    catalog.insert(
        "F.KEYED".to_owned(),
        collection(CollectionKind::StringIndexTable, "F.BASE"),
    );
    catalog
}

pub(crate) fn fuzz_subtypes() -> std::collections::HashMap<Vec<u8>, String> {
    std::collections::HashMap::from([(FUZZ_DERIVED_OID.to_vec(), "F.DERIVED".to_owned())])
}

pub(crate) fn fuzz_oids() -> crate::types::TypeOids {
    let mut oids: crate::types::TypeOids = FUZZ_OBJECT_TYPES
        .iter()
        .chain(&["F.BASE"])
        .enumerate()
        .map(|(index, name)| ((*name).to_owned(), vec![index as u8; 16]))
        .collect();
    oids.insert("F.DERIVED".to_owned(), FUZZ_DERIVED_OID.to_vec());
    oids
}

pub fn decode_object_image(raw: &[u8]) {
    use crate::types::{TypeLookup, decode_object_with};
    let catalog = fuzz_catalog();
    let subtypes = fuzz_subtypes();
    let lookup = TypeLookup {
        catalog: &catalog,
        subtypes: &subtypes,
    };
    for name in FUZZ_OBJECT_TYPES {
        if let Ok(value) = decode_object_with(raw, name, &lookup) {
            check_object_encoding(&value, name, &lookup);
        }
    }
}

pub(crate) fn check_object_encoding(
    value: &crate::types::ObjectValue,
    type_name: &str,
    lookup: &crate::types::TypeLookup<'_>,
) {
    use crate::types::{decode_object_with, encode_object};
    let oids = fuzz_oids();
    let Ok(encoded) = encode_object(value, type_name, lookup.catalog, &oids) else {
        return;
    };
    let decoded = decode_object_with(&encoded, type_name, lookup);
    assert!(
        decoded.is_ok(),
        "encoded object image does not decode: {decoded:?}"
    );
    let Ok(decoded) = decoded else {
        return;
    };
    let again = encode_object(&decoded, type_name, lookup.catalog, &oids);
    assert!(
        again.is_ok(),
        "decoded object does not encode again: {again:?}"
    );
    let Ok(again) = again else {
        return;
    };
    assert_eq!(encoded, again, "object encoding is not stable");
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
