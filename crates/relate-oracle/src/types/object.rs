use std::collections::HashMap;

use relate_common::wire::Reader;
use relate_common::{Decimal, Error, ErrorKind, Interval};

use super::{
    Column, FromSql, OracleType, Timestamp, decode_binary_double, decode_binary_float,
    decode_interval_ds, decode_interval_ym, decode_number, decode_timestamp,
};
use crate::proto::lob::{LocatorValue, encode_locator};

const XML_TYPE: &str = "SYS.XMLTYPE";
const OBJ_IS_DEGENERATE: u8 = 0x10;
const OBJ_NO_PREFIX_SEG: u8 = 0x04;
const OBJ_ATOMIC_NULL: u8 = 253;
const LONG_LENGTH: u8 = 254;
const NULL_LENGTH: u8 = 255;
const XML_TYPE_STRING: u32 = 0x4;
const XML_TYPE_LOB: u32 = 0x1;
const XML_TYPE_SKIP_NEXT_4: u32 = 0x100000;
const XML_VERSION_LEN: usize = 1;
const XML_SKIP_LEN: usize = 4;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum ObjectValue {
    Null,
    Number(Decimal),
    Text(String),
    Raw(Vec<u8>),
    Float(f64),
    Bool(bool),
    Timestamp(Timestamp),
    Interval(Interval),
    Lob(super::Lob),
    Xml(String),
    Object {
        type_name: String,
        attributes: Vec<(String, ObjectValue)>,
    },
    Collection {
        type_name: String,
        elements: Vec<ObjectValue>,
    },
}

impl ObjectValue {
    pub fn attribute(&self, name: &str) -> Option<&ObjectValue> {
        match self {
            Self::Object { attributes, .. } => attributes
                .iter()
                .find(|(attribute, _)| attribute.eq_ignore_ascii_case(name))
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn elements(&self) -> Option<&[ObjectValue]> {
        match self {
            Self::Collection { elements, .. } => Some(elements),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarKind {
    Number,
    Text,
    NationalText,
    Raw,
    BinaryFloat,
    BinaryDouble,
    Boolean,
    Date,
    Timestamp,
    IntervalDs,
    IntervalYm,
    Clob,
    NClob,
    Blob,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttributeKind {
    Scalar(ScalarKind),
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectType {
    Object {
        attributes: Vec<(String, AttributeKind)>,
    },
    Collection {
        is_index_table: bool,
        element: AttributeKind,
    },
}

pub type TypeCatalog = HashMap<String, ObjectType>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectImage {
    type_name: String,
    image: Vec<u8>,
}

impl ObjectImage {
    pub fn type_name(&self) -> &str {
        &self.type_name
    }

    pub fn raw(&self) -> &[u8] {
        &self.image
    }

    pub(crate) fn image(&self) -> &[u8] {
        &self.image
    }
}

impl FromSql for ObjectImage {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        if column.oracle_type != OracleType::Object {
            return Err(super::mismatch(column, "ObjectImage"));
        }
        let type_name = column.type_name.clone().ok_or_else(|| {
            Error::decode(format!("column {} has no object type name", column.name))
        })?;
        Ok(Self {
            type_name,
            image: super::require(column, raw)?.to_vec(),
        })
    }

    fn accepts_object() -> bool {
        true
    }
}

pub(crate) fn is_xml_column(column: &Column) -> bool {
    column.oracle_type == OracleType::Object && column.type_name.as_deref() == Some(XML_TYPE)
}

pub(crate) fn scalar_kind(type_name: &str) -> Option<ScalarKind> {
    let upper = type_name.to_ascii_uppercase();
    let kind = match upper.as_str() {
        "NUMBER" | "INTEGER" | "FLOAT" | "DECIMAL" | "SMALLINT" | "REAL" | "DOUBLE PRECISION" => {
            ScalarKind::Number
        }
        "VARCHAR2" | "VARCHAR" | "CHAR" => ScalarKind::Text,
        "NVARCHAR2" | "NCHAR" => ScalarKind::NationalText,
        "RAW" => ScalarKind::Raw,
        "BINARY_FLOAT" => ScalarKind::BinaryFloat,
        "BINARY_DOUBLE" => ScalarKind::BinaryDouble,
        "BOOLEAN" => ScalarKind::Boolean,
        "DATE" => ScalarKind::Date,
        "CLOB" => ScalarKind::Clob,
        "NCLOB" => ScalarKind::NClob,
        "BLOB" => ScalarKind::Blob,
        other if other.starts_with("TIMESTAMP") => ScalarKind::Timestamp,
        other if other.starts_with("INTERVAL DAY") => ScalarKind::IntervalDs,
        other if other.starts_with("INTERVAL YEAR") => ScalarKind::IntervalYm,
        _ => return None,
    };
    Some(kind)
}

pub(crate) fn decode_xml(image: &[u8]) -> Result<String, Error> {
    let mut reader = Reader::new(image);
    read_header(&mut reader)?;
    reader.skip(XML_VERSION_LEN)?;
    let flag = reader.u32_be()?;
    if flag & XML_TYPE_SKIP_NEXT_4 != 0 {
        reader.skip(XML_SKIP_LEN)?;
    }
    let rest = reader.rest();
    if flag & XML_TYPE_STRING != 0 {
        return String::from_utf8(rest.to_vec())
            .map_err(|_| Error::decode("XMLTYPE text is not valid UTF-8"));
    }
    if flag & XML_TYPE_LOB != 0 {
        return Err(unsupported(
            "XMLTYPE stored as a LOB; select it with xmlserialize(... as clob)",
        ));
    }
    Err(Error::decode(format!(
        "unexpected XMLTYPE storage flag {flag:#x}"
    )))
}

pub(crate) fn decode_object(
    image: &[u8],
    type_name: &str,
    catalog: &TypeCatalog,
) -> Result<ObjectValue, Error> {
    let mut reader = Reader::new(image);
    read_header(&mut reader)?;
    let decoder = Decoder { catalog };
    decoder.unpack(&mut reader, type_name, 0)
}

struct Decoder<'a> {
    catalog: &'a TypeCatalog,
}

impl Decoder<'_> {
    fn object_type(&self, type_name: &str) -> Result<&ObjectType, Error> {
        self.catalog
            .get(type_name)
            .ok_or_else(|| Error::decode(format!("no metadata for object type {type_name}")))
    }

    fn unpack(
        &self,
        reader: &mut Reader<'_>,
        type_name: &str,
        depth: usize,
    ) -> Result<ObjectValue, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::decode("object value is nested too deeply"));
        }
        match self.object_type(type_name)? {
            ObjectType::Object { attributes } => {
                let mut values = Vec::with_capacity(attributes.len());
                for (name, kind) in attributes {
                    values.push((name.clone(), self.value(reader, kind, false, depth)?));
                }
                Ok(ObjectValue::Object {
                    type_name: type_name.to_owned(),
                    attributes: values,
                })
            }
            ObjectType::Collection {
                is_index_table,
                element,
            } => {
                let _flags = reader.u8()?;
                let count = read_length(reader)? as usize;
                let mut elements = Vec::with_capacity(count.min(reader.remaining()));
                for _ in 0..count {
                    if *is_index_table {
                        let _index = reader.i32_be()?;
                    }
                    elements.push(self.value(reader, element, true, depth)?);
                }
                Ok(ObjectValue::Collection {
                    type_name: type_name.to_owned(),
                    elements,
                })
            }
        }
    }

    fn value(
        &self,
        reader: &mut Reader<'_>,
        kind: &AttributeKind,
        is_in_collection: bool,
        depth: usize,
    ) -> Result<ObjectValue, Error> {
        match kind {
            AttributeKind::Scalar(scalar) => scalar_value(read_bytes(reader)?, scalar),
            AttributeKind::Named(name) if name == XML_TYPE => match read_bytes(reader)? {
                Some(bytes) => decode_xml(bytes).map(ObjectValue::Xml),
                None => Ok(ObjectValue::Null),
            },
            AttributeKind::Named(name) => {
                let is_collection =
                    matches!(self.object_type(name)?, ObjectType::Collection { .. });
                if is_atomic_null(reader, is_collection || is_in_collection)? {
                    return Ok(ObjectValue::Null);
                }
                if is_collection || is_in_collection {
                    let Some(bytes) = read_bytes(reader)? else {
                        return Ok(ObjectValue::Null);
                    };
                    let mut nested = Reader::new(bytes);
                    read_header(&mut nested)?;
                    return self.unpack(&mut nested, name, depth + 1);
                }
                self.unpack(reader, name, depth + 1)
            }
        }
    }
}

fn scalar_value(bytes: Option<&[u8]>, kind: &ScalarKind) -> Result<ObjectValue, Error> {
    let Some(bytes) = bytes else {
        return Ok(ObjectValue::Null);
    };
    let value = match kind {
        ScalarKind::Number => ObjectValue::Number(decode_number(bytes)?),
        ScalarKind::Text => ObjectValue::Text(
            String::from_utf8(bytes.to_vec())
                .map_err(|_| Error::decode("object text attribute is not UTF-8"))?,
        ),
        ScalarKind::NationalText => {
            let (pairs, rest) = bytes.as_chunks::<2>();
            if !rest.is_empty() {
                return Err(Error::decode(
                    "object national text attribute is not UTF-16",
                ));
            }
            let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
            ObjectValue::Text(
                String::from_utf16(&units)
                    .map_err(|_| Error::decode("object national text attribute is not UTF-16"))?,
            )
        }
        ScalarKind::Raw => ObjectValue::Raw(bytes.to_vec()),
        ScalarKind::BinaryFloat => ObjectValue::Float(f64::from(decode_binary_float(bytes)?)),
        ScalarKind::BinaryDouble => ObjectValue::Float(decode_binary_double(bytes)?),
        ScalarKind::Boolean => ObjectValue::Bool(bytes.last() == Some(&1)),
        ScalarKind::Date | ScalarKind::Timestamp => {
            ObjectValue::Timestamp(decode_timestamp(bytes)?)
        }
        ScalarKind::IntervalDs => ObjectValue::Interval(decode_interval_ds(bytes)?),
        ScalarKind::IntervalYm => ObjectValue::Interval(decode_interval_ym(bytes)?),
        ScalarKind::Clob | ScalarKind::NClob | ScalarKind::Blob => {
            ObjectValue::Lob(lob_from_locator(bytes, kind)?)
        }
    };
    Ok(value)
}

fn lob_from_locator(locator: &[u8], kind: &ScalarKind) -> Result<super::Lob, Error> {
    let lob_kind = match kind {
        ScalarKind::Clob => super::LobKind::Clob,
        ScalarKind::NClob => super::LobKind::NClob,
        _ => super::LobKind::Blob,
    };
    let encoded = encode_locator(&LocatorValue {
        size: 0,
        chunk_size: 0,
        locator: locator.to_vec(),
    });
    super::Lob::from_locator(lob_kind, &encoded)
}

fn read_header(reader: &mut Reader<'_>) -> Result<(), Error> {
    let flags = reader.u8()?;
    let _version = reader.u8()?;
    let _ = read_length(reader)?;
    if flags & OBJ_IS_DEGENERATE != 0 {
        return Err(unsupported("object value stored in a LOB"));
    }
    if flags & OBJ_NO_PREFIX_SEG == 0 {
        let prefix = read_length(reader)? as usize;
        reader.skip(prefix)?;
    }
    Ok(())
}

fn read_length(reader: &mut Reader<'_>) -> Result<u32, Error> {
    match reader.u8()? {
        LONG_LENGTH => reader.u32_be(),
        short => Ok(u32::from(short)),
    }
}

fn read_bytes<'a>(reader: &mut Reader<'a>) -> Result<Option<&'a [u8]>, Error> {
    match reader.u8()? {
        0 | NULL_LENGTH => Ok(None),
        LONG_LENGTH => {
            let len = reader.u32_be()? as usize;
            reader.take(len).map(Some)
        }
        len => reader.take(usize::from(len)).map(Some),
    }
}

fn is_atomic_null(reader: &mut Reader<'_>, is_collection: bool) -> Result<bool, Error> {
    let next = reader.peek_u8()?;
    if next == OBJ_ATOMIC_NULL || (is_collection && next == NULL_LENGTH) {
        reader.skip(1)?;
        return Ok(true);
    }
    Ok(false)
}

fn unsupported(message: &str) -> Error {
    Error::new(ErrorKind::Unsupported, message.to_owned()).with_connection_usable(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point_catalog() -> TypeCatalog {
        let mut catalog = TypeCatalog::new();
        catalog.insert(
            "APP.POINT".into(),
            ObjectType::Object {
                attributes: vec![
                    ("X".into(), AttributeKind::Scalar(ScalarKind::Number)),
                    ("LABEL".into(), AttributeKind::Scalar(ScalarKind::Text)),
                ],
            },
        );
        catalog
    }

    #[test]
    fn should_decodeAttributes_when_imageIsObject() {
        let image = [OBJ_NO_PREFIX_SEG, 1, 9, 2, 0xc1, 0x08, 2, b'h', b'i'];

        let value = decode_object(&image, "APP.POINT", &point_catalog()).unwrap();

        assert_eq!(
            value.attribute("x"),
            Some(&ObjectValue::Number(Decimal::from(7)))
        );
        assert_eq!(
            value.attribute("LABEL"),
            Some(&ObjectValue::Text("hi".into()))
        );
    }

    #[test]
    fn should_decodeNullAttribute_when_lengthIsNullIndicator() {
        let image = [OBJ_NO_PREFIX_SEG, 1, 4, NULL_LENGTH, 0];

        let value = decode_object(&image, "APP.POINT", &point_catalog()).unwrap();

        assert_eq!(value.attribute("X"), Some(&ObjectValue::Null));
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryImage(raw: Vec<u8>) {
            let _ = decode_object(&raw, "APP.POINT", &point_catalog());
            let _ = decode_xml(&raw);
        }
    }
}
