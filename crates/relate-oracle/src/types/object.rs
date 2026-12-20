use std::cell::RefCell;
use std::collections::HashMap;

use relate_common::wire::Reader;
use relate_common::{Decimal, Error, ErrorKind, Interval};

use super::{
    BindValue, Column, EncodeContext, FromSql, OracleType, Timestamp, ToSql, decode_binary_double,
    decode_binary_float, decode_interval_ds, decode_interval_ym, decode_number, decode_timestamp,
    encode_binary_double, encode_binary_float, encode_date, encode_interval_ds, encode_interval_ym,
    encode_number, encode_timestamp,
};
use crate::proto::buffer::Writer;
use crate::proto::lob::{LocatorValue, encode_locator};

pub(crate) const XML_TYPE: &str = "SYS.XMLTYPE";
const OBJ_IS_VERSION_81: u8 = 0x80;
const OBJ_IS_DEGENERATE: u8 = 0x10;
const OBJ_IS_COLLECTION: u8 = 0x08;
const OBJ_NO_PREFIX_SEG: u8 = 0x04;
const OBJ_IMAGE_VERSION: u8 = 1;
const OBJ_HAS_INDEXES: u8 = 0x10;
const OBJ_ATOMIC_NULL: u8 = 253;
const OBJ_TOP_LEVEL: u32 = 0x01;
const OBJ_MAX_SHORT_LENGTH: usize = 245;
const LONG_LENGTH: u8 = 254;
const NULL_LENGTH: u8 = 255;
const COLLECTION_PREFIX: [u8; 2] = [1, 1];
const SUBTYPE_PREFIX: u8 = 0x05;
const SIZE_SLOT: std::ops::Range<usize> = 3..7;
const XML_TYPE_STRING: u32 = 0x4;
const XML_TYPE_LOB: u32 = 0x1;
const XML_TYPE_SKIP_NEXT_4: u32 = 0x100000;
const XML_VERSION_LEN: usize = 1;
const XML_SKIP_LEN: usize = 4;
const MAX_DEPTH: usize = 64;
const TOID_PREFIX: [u8; 4] = [0x00, 0x22, 0x02, 0x08];
const TOID_EXTENT: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1];
const TYPE_OID_LEN: usize = 16;
const DATE_LEN: usize = 7;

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
    XmlLob(super::Lob),
    Object {
        type_name: String,
        attributes: Vec<(String, ObjectValue)>,
    },
    Collection {
        type_name: String,
        elements: Vec<ObjectValue>,
    },
    IndexedCollection {
        type_name: String,
        entries: Vec<(i32, ObjectValue)>,
    },
    KeyedCollection {
        type_name: String,
        entries: Vec<(String, ObjectValue)>,
    },
}

impl ObjectValue {
    pub fn object(type_name: impl Into<String>, attributes: Vec<(&str, ObjectValue)>) -> Self {
        Self::Object {
            type_name: type_name.into(),
            attributes: attributes
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        }
    }

    pub fn collection(type_name: impl Into<String>, elements: Vec<ObjectValue>) -> Self {
        Self::Collection {
            type_name: type_name.into(),
            elements,
        }
    }

    pub fn indexed(type_name: impl Into<String>, entries: Vec<(i32, ObjectValue)>) -> Self {
        Self::IndexedCollection {
            type_name: type_name.into(),
            entries,
        }
    }

    pub fn keyed(type_name: impl Into<String>, entries: Vec<(String, ObjectValue)>) -> Self {
        Self::KeyedCollection {
            type_name: type_name.into(),
            entries,
        }
    }

    pub fn type_name(&self) -> Option<&str> {
        match self {
            Self::Object { type_name, .. }
            | Self::Collection { type_name, .. }
            | Self::IndexedCollection { type_name, .. }
            | Self::KeyedCollection { type_name, .. } => Some(type_name),
            _ => None,
        }
    }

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

    pub fn entries(&self) -> Option<&[(i32, ObjectValue)]> {
        match self {
            Self::IndexedCollection { entries, .. } => Some(entries),
            _ => None,
        }
    }

    pub fn keyed_entries(&self) -> Option<&[(String, ObjectValue)]> {
        match self {
            Self::KeyedCollection { entries, .. } => Some(entries),
            _ => None,
        }
    }

    fn children(&self) -> Vec<&ObjectValue> {
        match self {
            Self::Object { attributes, .. } => attributes.iter().map(|(_, value)| value).collect(),
            Self::Collection { elements, .. } => elements.iter().collect(),
            Self::IndexedCollection { entries, .. } => {
                entries.iter().map(|(_, value)| value).collect()
            }
            Self::KeyedCollection { entries, .. } => {
                entries.iter().map(|(_, value)| value).collect()
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn nested_type_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut pending = vec![self];
        while let Some(value) = pending.pop() {
            if let Some(name) = value.type_name() {
                names.push(name.to_owned());
            }
            pending.extend(value.children());
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    pub(crate) fn xml_lobs_mut(&mut self) -> Vec<&mut ObjectValue> {
        let mut found = Vec::new();
        let mut pending = vec![self];
        while let Some(value) = pending.pop() {
            match value {
                Self::XmlLob(_) => found.push(value),
                Self::Object { attributes, .. } => {
                    pending.extend(attributes.iter_mut().map(|(_, value)| value));
                }
                Self::Collection { elements, .. } => pending.extend(elements.iter_mut()),
                Self::IndexedCollection { entries, .. } => {
                    pending.extend(entries.iter_mut().map(|(_, value)| value));
                }
                Self::KeyedCollection { entries, .. } => {
                    pending.extend(entries.iter_mut().map(|(_, value)| value));
                }
                _ => {}
            }
        }
        found
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarKind {
    Number,
    Integer,
    Text,
    NationalText,
    Raw,
    BinaryFloat,
    BinaryDouble,
    Boolean,
    Date,
    Timestamp,
    TimestampTz,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionKind {
    IndexTable,
    StringIndexTable,
    NestedTable,
    Varray,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectType {
    Object {
        attributes: Vec<(String, AttributeKind)>,
    },
    Collection {
        kind: CollectionKind,
        element: AttributeKind,
    },
}

pub type TypeCatalog = HashMap<String, ObjectType>;

pub(crate) type TypeOids = HashMap<String, Vec<u8>>;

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

impl ToSql for ObjectValue {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        let type_name = self.type_name().ok_or_else(|| {
            Error::encode(
                "only objects and collections can be bound as ObjectValue; bind a scalar directly or use OutObject for a NULL object",
            )
            .with_reached_server(false)
        })?;
        Ok(BindValue::object(type_name.to_owned(), Some(self.clone())))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutObject {
    type_name: String,
}

impl OutObject {
    pub fn new(type_name: impl Into<String>) -> Self {
        Self {
            type_name: type_name.into(),
        }
    }
}

impl ToSql for OutObject {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::object(self.type_name.clone(), None))
    }
}

pub(crate) fn toid_for(type_oid: &[u8]) -> Vec<u8> {
    let mut toid = TOID_PREFIX.to_vec();
    toid.extend_from_slice(type_oid);
    toid.extend_from_slice(&TOID_EXTENT);
    toid
}

pub(crate) fn object_bind_wire(toid: &[u8], image: Option<&[u8]>) -> Vec<u8> {
    let mut writer = Writer::new();
    match image {
        Some(image) => {
            writer.bytes_with_two_lengths(Some(toid));
            writer.ub4(0);
            writer.ub4(0);
            writer.ub4(0);
            writer.ub4(image.len() as u32);
            writer.ub4(OBJ_TOP_LEVEL);
            writer.bytes_with_length(image);
        }
        None => {
            writer.ub4(0);
            writer.ub4(0);
            writer.ub4(0);
            writer.ub2(0);
            writer.ub4(0);
            writer.ub4(OBJ_TOP_LEVEL);
        }
    }
    writer.into_inner().to_vec()
}

pub(crate) fn is_xml_column(column: &Column) -> bool {
    column.oracle_type == OracleType::Object && column.type_name.as_deref() == Some(XML_TYPE)
}

pub(crate) fn scalar_kind(type_name: &str) -> Option<ScalarKind> {
    let upper = type_name.to_ascii_uppercase();
    let kind = match upper.as_str() {
        "NUMBER" | "FLOAT" | "DECIMAL" | "REAL" | "DOUBLE PRECISION" | "INTEGER" | "SMALLINT" => {
            ScalarKind::Number
        }
        "PLS_INTEGER" | "BINARY_INTEGER" | "PL/SQL PLS INTEGER" | "PL/SQL BINARY INTEGER" => {
            ScalarKind::Integer
        }
        "VARCHAR2" | "VARCHAR" | "CHAR" => ScalarKind::Text,
        "NVARCHAR2" | "NCHAR" => ScalarKind::NationalText,
        "RAW" => ScalarKind::Raw,
        "BINARY_FLOAT" => ScalarKind::BinaryFloat,
        "BINARY_DOUBLE" => ScalarKind::BinaryDouble,
        "BOOLEAN" | "PL/SQL BOOLEAN" => ScalarKind::Boolean,
        "DATE" => ScalarKind::Date,
        "CLOB" => ScalarKind::Clob,
        "NCLOB" => ScalarKind::NClob,
        "BLOB" => ScalarKind::Blob,
        other if other.starts_with("TIMESTAMP") && other.contains("TIME ZONE") => {
            ScalarKind::TimestampTz
        }
        other if other.starts_with("TIMESTAMP") => ScalarKind::Timestamp,
        other if other.starts_with("INTERVAL DAY") => ScalarKind::IntervalDs,
        other if other.starts_with("INTERVAL YEAR") => ScalarKind::IntervalYm,
        _ => return None,
    };
    Some(kind)
}

pub(crate) enum XmlContent {
    Text(String),
    Lob(super::Lob),
}

pub(crate) fn decode_xml_content(image: &[u8]) -> Result<XmlContent, Error> {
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
            .map(XmlContent::Text)
            .map_err(|_| Error::decode("XMLTYPE text is not valid UTF-8"));
    }
    if flag & XML_TYPE_LOB != 0 {
        return lob_from_locator(rest, &ScalarKind::Clob).map(XmlContent::Lob);
    }
    Err(Error::decode(format!(
        "unexpected XMLTYPE storage flag {flag:#x}"
    )))
}

pub(crate) fn decode_xml(image: &[u8]) -> Result<String, Error> {
    match decode_xml_content(image)? {
        XmlContent::Text(text) => Ok(text),
        XmlContent::Lob(_) => Err(unsupported(
            "this XMLTYPE value is stored as a LOB; read the column as ObjectImage and call Connection::read_xml",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MissingType {
    Oid(Vec<u8>),
    Name(String),
}

pub(crate) struct TypeLookup<'a> {
    pub(crate) catalog: &'a TypeCatalog,
    pub(crate) subtypes: &'a HashMap<Vec<u8>, String>,
}

pub(crate) fn decode_object_with(
    image: &[u8],
    type_name: &str,
    lookup: &TypeLookup<'_>,
) -> Result<ObjectValue, (Error, Option<MissingType>)> {
    let decoder = Decoder {
        lookup,
        missing: RefCell::new(None),
    };
    decoder
        .image(image, type_name, 0)
        .map_err(|error| (error, decoder.missing.into_inner()))
}

struct Decoder<'a> {
    lookup: &'a TypeLookup<'a>,
    missing: RefCell<Option<MissingType>>,
}

impl Decoder<'_> {
    fn object_type(&self, type_name: &str) -> Result<&ObjectType, Error> {
        self.lookup.catalog.get(type_name).ok_or_else(|| {
            self.missing
                .replace(Some(MissingType::Name(type_name.to_owned())));
            Error::decode(format!("no metadata for object type {type_name}"))
        })
    }

    fn image(&self, image: &[u8], declared: &str, depth: usize) -> Result<ObjectValue, Error> {
        if declared == XML_TYPE {
            return Ok(match decode_xml_content(image)? {
                XmlContent::Text(text) => ObjectValue::Xml(text),
                XmlContent::Lob(lob) => ObjectValue::XmlLob(lob),
            });
        }
        let mut reader = Reader::new(image);
        let header = read_header(&mut reader)?;
        let actual = self.actual_type(&header, declared)?;
        self.unpack(&mut reader, &actual, depth)
    }

    fn actual_type(&self, header: &Header<'_>, declared: &str) -> Result<String, Error> {
        let Some(oid) = header.subtype_oid() else {
            return Ok(declared.to_owned());
        };
        match self.lookup.subtypes.get(oid) {
            Some(name) if name.is_empty() => Ok(declared.to_owned()),
            Some(name) => Ok(name.clone()),
            None => {
                self.missing.replace(Some(MissingType::Oid(oid.to_vec())));
                Err(Error::decode(
                    "object value has a subtype that is not loaded yet",
                ))
            }
        }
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
            ObjectType::Collection { kind, element } => {
                let _flags = reader.u8()?;
                let count = read_length(reader)? as usize;
                let capacity = count.min(reader.remaining());
                let type_name = type_name.to_owned();
                match kind {
                    CollectionKind::IndexTable => {
                        let mut entries = Vec::with_capacity(capacity);
                        for _ in 0..count {
                            let index = reader.i32_be()?;
                            entries.push((index, self.value(reader, element, true, depth)?));
                        }
                        Ok(ObjectValue::IndexedCollection { type_name, entries })
                    }
                    CollectionKind::StringIndexTable => {
                        let mut entries = Vec::with_capacity(capacity);
                        for _ in 0..count {
                            let key = read_text(reader)?;
                            entries.push((key, self.value(reader, element, true, depth)?));
                        }
                        Ok(ObjectValue::KeyedCollection { type_name, entries })
                    }
                    CollectionKind::NestedTable | CollectionKind::Varray => {
                        let mut elements = Vec::with_capacity(capacity);
                        for _ in 0..count {
                            elements.push(self.value(reader, element, true, depth)?);
                        }
                        Ok(ObjectValue::Collection {
                            type_name,
                            elements,
                        })
                    }
                }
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
                Some(bytes) => self.image(bytes, XML_TYPE, depth + 1),
                None => Ok(ObjectValue::Null),
            },
            AttributeKind::Named(name) => {
                let is_collection =
                    matches!(self.object_type(name)?, ObjectType::Collection { .. });
                if is_atomic_null(reader, is_collection || is_in_collection)? {
                    return Ok(ObjectValue::Null);
                }
                if is_collection || is_in_collection {
                    return match read_bytes(reader)? {
                        Some(bytes) => self.image(bytes, name, depth + 1),
                        None => Ok(ObjectValue::Null),
                    };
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
        ScalarKind::Integer => {
            let array: [u8; 4] = bytes
                .try_into()
                .map_err(|_| Error::decode("PLS_INTEGER attribute is not 4 bytes"))?;
            ObjectValue::Number(Decimal::from(i32::from_be_bytes(array)))
        }
        ScalarKind::Text => ObjectValue::Text(utf8(bytes)?),
        ScalarKind::NationalText => ObjectValue::Text(utf16(bytes)?),
        ScalarKind::Raw => ObjectValue::Raw(bytes.to_vec()),
        ScalarKind::BinaryFloat => ObjectValue::Float(f64::from(decode_binary_float(bytes)?)),
        ScalarKind::BinaryDouble => ObjectValue::Float(decode_binary_double(bytes)?),
        ScalarKind::Boolean => ObjectValue::Bool(bytes.last() == Some(&1)),
        ScalarKind::Date | ScalarKind::Timestamp | ScalarKind::TimestampTz => {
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

fn utf8(bytes: &[u8]) -> Result<String, Error> {
    String::from_utf8(bytes.to_vec())
        .map_err(|_| Error::decode("object text attribute is not UTF-8"))
}

fn utf16(bytes: &[u8]) -> Result<String, Error> {
    let invalid = || Error::decode("object national text attribute is not UTF-16");
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(invalid());
    }
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).map_err(|_| invalid())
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

struct Header<'a> {
    prefix: &'a [u8],
}

impl Header<'_> {
    fn subtype_oid(&self) -> Option<&[u8]> {
        match self.prefix.split_first() {
            Some((&SUBTYPE_PREFIX, oid)) if oid.len() == TYPE_OID_LEN => Some(oid),
            _ => None,
        }
    }
}

fn read_header<'a>(reader: &mut Reader<'a>) -> Result<Header<'a>, Error> {
    let flags = reader.u8()?;
    let _version = reader.u8()?;
    let _ = read_length(reader)?;
    if flags & OBJ_IS_DEGENERATE != 0 {
        return Err(unsupported("object value stored in a LOB"));
    }
    if flags & OBJ_NO_PREFIX_SEG != 0 {
        return Ok(Header { prefix: &[] });
    }
    let prefix = read_length(reader)? as usize;
    Ok(Header {
        prefix: reader.take(prefix)?,
    })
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

fn read_text(reader: &mut Reader<'_>) -> Result<String, Error> {
    let bytes = read_bytes(reader)?.unwrap_or_default();
    utf8(bytes)
}

fn is_atomic_null(reader: &mut Reader<'_>, is_collection: bool) -> Result<bool, Error> {
    let next = reader.peek_u8()?;
    if next == OBJ_ATOMIC_NULL || (is_collection && next == NULL_LENGTH) {
        reader.skip(1)?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn encode_object(
    value: &ObjectValue,
    type_name: &str,
    catalog: &TypeCatalog,
    oids: &TypeOids,
) -> Result<Vec<u8>, Error> {
    let encoder = Encoder { catalog, oids };
    encoder.image(value, type_name, 0)
}

struct Encoder<'a> {
    catalog: &'a TypeCatalog,
    oids: &'a TypeOids,
}

impl Encoder<'_> {
    fn object_type(&self, type_name: &str) -> Result<&ObjectType, Error> {
        self.catalog
            .get(type_name)
            .ok_or_else(|| Error::encode(format!("no metadata for object type {type_name}")))
    }

    fn image(&self, value: &ObjectValue, declared: &str, depth: usize) -> Result<Vec<u8>, Error> {
        let actual = value.type_name().unwrap_or(declared);
        let object_type = self.object_type(actual)?;
        let mut out = Vec::new();
        let is_collection = matches!(object_type, ObjectType::Collection { .. });
        let subtype_oid = if actual.eq_ignore_ascii_case(declared) {
            None
        } else {
            Some(self.oids.get(actual).ok_or_else(|| {
                Error::encode(format!("no type identifier for object type {actual}"))
            })?)
        };
        let flags = match (is_collection, subtype_oid) {
            (true, _) => OBJ_IS_VERSION_81 | OBJ_IS_COLLECTION,
            (false, Some(_)) => OBJ_IS_VERSION_81,
            (false, None) => OBJ_IS_VERSION_81 | OBJ_NO_PREFIX_SEG,
        };
        out.extend_from_slice(&[flags, OBJ_IMAGE_VERSION, LONG_LENGTH, 0, 0, 0, 0]);
        match subtype_oid {
            Some(oid) if !is_collection => {
                out.push((1 + oid.len()) as u8);
                out.push(SUBTYPE_PREFIX);
                out.extend_from_slice(oid);
            }
            _ if is_collection => out.extend_from_slice(&COLLECTION_PREFIX),
            _ => {}
        }
        self.body(&mut out, value, actual, depth)?;
        let size = u32::try_from(out.len())
            .map_err(|_| Error::encode("object value is larger than 4 GiB"))?
            .to_be_bytes();
        if let Some(slot) = out.get_mut(SIZE_SLOT) {
            slot.copy_from_slice(&size);
        }
        Ok(out)
    }

    fn body(
        &self,
        out: &mut Vec<u8>,
        value: &ObjectValue,
        type_name: &str,
        depth: usize,
    ) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(Error::encode("object value is nested too deeply"));
        }
        match (self.object_type(type_name)?, value) {
            (
                ObjectType::Object { attributes },
                ObjectValue::Object {
                    attributes: given, ..
                },
            ) => {
                check_attributes(type_name, attributes, given)?;
                for (name, kind) in attributes {
                    let attribute = given
                        .iter()
                        .find(|(given_name, _)| given_name.eq_ignore_ascii_case(name))
                        .map_or(&ObjectValue::Null, |(_, value)| value);
                    self.value(out, attribute, kind, false, depth)?;
                }
                Ok(())
            }
            (
                ObjectType::Collection {
                    kind: CollectionKind::NestedTable | CollectionKind::Varray,
                    element,
                },
                ObjectValue::Collection { elements, .. },
            ) => {
                out.push(0);
                write_length(out, elements.len())?;
                for item in elements {
                    self.value(out, item, element, true, depth)?;
                }
                Ok(())
            }
            (
                ObjectType::Collection {
                    kind: CollectionKind::IndexTable,
                    element,
                },
                ObjectValue::IndexedCollection { entries, .. },
            ) => {
                out.push(OBJ_HAS_INDEXES);
                write_length(out, entries.len())?;
                let mut sorted: Vec<&(i32, ObjectValue)> = entries.iter().collect();
                sorted.sort_by_key(|(index, _)| *index);
                for (index, item) in sorted {
                    out.extend_from_slice(&index.to_be_bytes());
                    self.value(out, item, element, true, depth)?;
                }
                Ok(())
            }
            (
                ObjectType::Collection {
                    kind: CollectionKind::StringIndexTable,
                    element,
                },
                ObjectValue::KeyedCollection { entries, .. },
            ) => {
                out.push(0);
                write_length(out, entries.len())?;
                for (key, item) in entries {
                    write_bytes(out, key.as_bytes())?;
                    self.value(out, item, element, true, depth)?;
                }
                Ok(())
            }
            _ => Err(Error::encode(format!(
                "value does not match the shape of object type {type_name}"
            ))),
        }
    }

    fn value(
        &self,
        out: &mut Vec<u8>,
        value: &ObjectValue,
        kind: &AttributeKind,
        is_in_collection: bool,
        depth: usize,
    ) -> Result<(), Error> {
        match (kind, value) {
            (AttributeKind::Named(name), ObjectValue::Null) => {
                let is_nested_image = name == XML_TYPE
                    || is_in_collection
                    || matches!(self.object_type(name)?, ObjectType::Collection { .. });
                out.push(if is_nested_image {
                    NULL_LENGTH
                } else {
                    OBJ_ATOMIC_NULL
                });
                Ok(())
            }
            (AttributeKind::Scalar(_), ObjectValue::Null) => {
                out.push(NULL_LENGTH);
                Ok(())
            }
            (AttributeKind::Scalar(scalar), _) => {
                let bytes = scalar_bytes(value, scalar)?;
                if bytes.is_empty() {
                    out.push(NULL_LENGTH);
                    return Ok(());
                }
                write_bytes(out, &bytes)
            }
            (AttributeKind::Named(name), _) if name == XML_TYPE => Err(unsupported(
                "binding XMLTYPE attributes is not supported; bind the XML as a string and convert it with xmltype() in SQL",
            )),
            (AttributeKind::Named(name), _) => {
                let actual = value.type_name().ok_or_else(|| {
                    Error::encode(format!("attribute expects an object of type {name}"))
                })?;
                let is_collection =
                    matches!(self.object_type(name)?, ObjectType::Collection { .. });
                if is_collection || is_in_collection {
                    let image = self.image(value, name, depth + 1)?;
                    return write_bytes(out, &image);
                }
                if !actual.eq_ignore_ascii_case(name) {
                    return Err(unsupported(&format!(
                        "an embedded attribute of type {name} cannot hold a subtype value ({actual}); subtypes are supported at the top level and as collection elements"
                    )));
                }
                self.body(out, value, name, depth + 1)
            }
        }
    }
}

fn check_attributes(
    type_name: &str,
    attributes: &[(String, AttributeKind)],
    given: &[(String, ObjectValue)],
) -> Result<(), Error> {
    for (name, _) in given {
        if !attributes
            .iter()
            .any(|(expected, _)| expected.eq_ignore_ascii_case(name))
        {
            return Err(Error::encode(format!(
                "object type {type_name} has no attribute {name}"
            )));
        }
    }
    Ok(())
}

fn scalar_bytes(value: &ObjectValue, kind: &ScalarKind) -> Result<Vec<u8>, Error> {
    let mismatch = || {
        Error::encode(format!(
            "value {value:?} does not fit an attribute of kind {kind:?}"
        ))
    };
    match (kind, value) {
        (ScalarKind::Number, ObjectValue::Number(number)) => encode_number(number),
        (ScalarKind::Integer, ObjectValue::Number(number)) => Ok(i32::try_from(number)
            .map_err(|_| mismatch())?
            .to_be_bytes()
            .to_vec()),
        (ScalarKind::Text, ObjectValue::Text(text)) => Ok(text.as_bytes().to_vec()),
        (ScalarKind::NationalText, ObjectValue::Text(text)) => {
            Ok(text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        }
        (ScalarKind::Raw, ObjectValue::Raw(bytes)) => Ok(bytes.clone()),
        (ScalarKind::BinaryFloat, ObjectValue::Float(float)) => {
            let narrow = *float as f32;
            if f64::from(narrow) != *float && !float.is_nan() {
                return Err(Error::encode(format!(
                    "{float} cannot be stored exactly in BINARY_FLOAT"
                )));
            }
            Ok(encode_binary_float(narrow))
        }
        (ScalarKind::BinaryDouble, ObjectValue::Float(float)) => Ok(encode_binary_double(*float)),
        (ScalarKind::Boolean, ObjectValue::Bool(flag)) => {
            Ok(u32::from(*flag).to_be_bytes().to_vec())
        }
        (ScalarKind::Date, ObjectValue::Timestamp(timestamp)) => encode_date(timestamp),
        (ScalarKind::Timestamp, ObjectValue::Timestamp(timestamp)) => {
            let local = Timestamp {
                time_zone: None,
                ..*timestamp
            };
            Ok(trim_zero_fraction(encode_timestamp(&local)?))
        }
        (ScalarKind::TimestampTz, ObjectValue::Timestamp(timestamp)) => {
            if timestamp.offset_minutes().is_none() {
                return Err(Error::encode(
                    "a TIMESTAMP WITH TIME ZONE attribute needs a value with a UTC offset",
                ));
            }
            encode_timestamp(timestamp)
        }
        (ScalarKind::IntervalDs, ObjectValue::Interval(interval)) => encode_interval_ds(interval),
        (ScalarKind::IntervalYm, ObjectValue::Interval(interval)) => encode_interval_ym(interval),
        (ScalarKind::Clob | ScalarKind::NClob | ScalarKind::Blob, ObjectValue::Lob(lob)) => {
            Ok(lob.locator().to_vec())
        }
        _ => Err(mismatch()),
    }
}

fn trim_zero_fraction(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes
        .get(DATE_LEN..)
        .is_some_and(|fraction| fraction.iter().all(|byte| *byte == 0))
    {
        bytes.truncate(DATE_LEN);
    }
    bytes
}

fn write_length(out: &mut Vec<u8>, len: usize) -> Result<(), Error> {
    if len <= OBJ_MAX_SHORT_LENGTH {
        out.push(len as u8);
        return Ok(());
    }
    let len = u32::try_from(len).map_err(|_| Error::encode("object value is larger than 4 GiB"))?;
    out.push(LONG_LENGTH);
    out.extend_from_slice(&len.to_be_bytes());
    Ok(())
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), Error> {
    write_length(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn unsupported(message: &str) -> Error {
    Error::new(ErrorKind::Unsupported, message.to_owned()).with_connection_usable(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzzing::{check_object_encoding, fuzz_catalog, fuzz_oids, fuzz_subtypes};
    use proptest::prelude::*;

    fn decode_object(
        image: &[u8],
        type_name: &str,
        catalog: &TypeCatalog,
    ) -> Result<ObjectValue, Error> {
        let subtypes = HashMap::new();
        let lookup = TypeLookup {
            catalog,
            subtypes: &subtypes,
        };
        decode_object_with(image, type_name, &lookup).map_err(|(error, _)| error)
    }

    fn round_trip(value: &ObjectValue, type_name: &str) -> ObjectValue {
        let catalog = fuzz_catalog();
        let subtypes = fuzz_subtypes();
        let lookup = TypeLookup {
            catalog: &catalog,
            subtypes: &subtypes,
        };
        let image = encode_object(value, type_name, &catalog, &fuzz_oids()).unwrap();
        decode_object_with(&image, type_name, &lookup)
            .map_err(|(error, _)| error)
            .unwrap()
    }

    fn text_value() -> impl Strategy<Value = ObjectValue> {
        prop_oneof![
            Just(ObjectValue::Null),
            "[a-zA-Z0-9 äöü€]{1,300}".prop_map(ObjectValue::Text),
        ]
    }

    fn number_value() -> impl Strategy<Value = ObjectValue> {
        prop_oneof![
            Just(ObjectValue::Null),
            any::<i64>().prop_map(|number| ObjectValue::Number(Decimal::from(number))),
        ]
    }

    fn base_value() -> impl Strategy<Value = ObjectValue> {
        let base = (number_value(), text_value())
            .prop_map(|(x, l)| ObjectValue::object("F.BASE", vec![("X", x), ("L", l)]));
        let derived = (number_value(), text_value(), 1i32..9999, 1u8..13, 1u8..29).prop_map(
            |(x, l, year, month, day)| {
                ObjectValue::object(
                    "F.DERIVED",
                    vec![
                        ("X", x),
                        ("L", l),
                        (
                            "Z",
                            ObjectValue::Timestamp(Timestamp::new(year, month, day, 1, 2, 3, 0)),
                        ),
                    ],
                )
            },
        );
        prop_oneof![Just(ObjectValue::Null), base, derived]
    }

    fn point_value() -> impl Strategy<Value = ObjectValue> {
        (
            number_value(),
            text_value(),
            proptest::option::of(any::<i32>()),
            proptest::option::of(any::<bool>()),
            proptest::collection::vec(any::<u8>(), 1..300),
            proptest::num::f64::NORMAL | proptest::num::f64::ZERO,
            base_value().prop_filter("embedded attributes hold the declared type", |value| {
                value.type_name() != Some("F.DERIVED")
            }),
        )
            .prop_map(|(x, name, n, flag, bytes, ratio, base)| {
                ObjectValue::object(
                    "F.POINT",
                    vec![
                        ("X", x),
                        ("NAME", name),
                        ("AT", ObjectValue::Null),
                        ("DOC", ObjectValue::Null),
                        ("NEXT", ObjectValue::Null),
                        (
                            "N",
                            n.map_or(ObjectValue::Null, |n| ObjectValue::Number(n.into())),
                        ),
                        ("FLAG", flag.map_or(ObjectValue::Null, ObjectValue::Bool)),
                        ("BYTES", ObjectValue::Raw(bytes)),
                        ("RATIO", ObjectValue::Float(ratio)),
                        ("SPAN", ObjectValue::Null),
                        ("ZONED", ObjectValue::Null),
                        ("BASE", base),
                    ],
                )
            })
    }

    proptest! {
        #[test]
        fn should_decodeSameValue_when_pointIsEncoded(point in point_value()) {
            prop_assert_eq!(round_trip(&point, "F.POINT"), point);
        }

        #[test]
        fn should_decodeSameValue_when_collectionsAreEncoded(
            bases in proptest::collection::vec(base_value(), 0..300),
            map in proptest::collection::btree_map(any::<i32>(), text_value(), 0..50),
            keyed in proptest::collection::vec(("[a-z]{1,30}", base_value()), 0..50),
        ) {
            let bases = ObjectValue::collection("F.BASES", bases);
            let map = ObjectValue::indexed("F.MAP", map.into_iter().collect());
            let keyed = ObjectValue::keyed("F.KEYED", keyed);

            prop_assert_eq!(round_trip(&bases, "F.BASES"), bases);
            prop_assert_eq!(round_trip(&map, "F.MAP"), map);
            prop_assert_eq!(round_trip(&keyed, "F.KEYED"), keyed);
        }

        #[test]
        fn should_encodeStably_when_imageDecodes(raw: Vec<u8>) {
            let catalog = fuzz_catalog();
            let subtypes = fuzz_subtypes();
            let lookup = TypeLookup { catalog: &catalog, subtypes: &subtypes };
            for name in crate::fuzzing::FUZZ_OBJECT_TYPES {
                if let Ok(value) = decode_object_with(&raw, name, &lookup) {
                    check_object_encoding(&value, name, &lookup);
                }
            }
        }
    }

    #[test]
    fn should_encodeNull_when_textIsEmpty() {
        let base = ObjectValue::object("F.BASE", vec![("L", ObjectValue::Text(String::new()))]);

        let decoded = round_trip(&base, "F.BASE");

        assert_eq!(decoded.attribute("L"), Some(&ObjectValue::Null));
    }

    #[test]
    fn should_sortIndexes_when_indexedCollectionIsEncoded() {
        let map = ObjectValue::indexed(
            "F.MAP",
            vec![
                (9, ObjectValue::Text("b".into())),
                (-1, ObjectValue::Text("a".into())),
            ],
        );

        let decoded = round_trip(&map, "F.MAP");

        assert_eq!(
            decoded.entries().unwrap(),
            &[
                (-1, ObjectValue::Text("a".into())),
                (9, ObjectValue::Text("b".into()))
            ]
        );
    }

    #[test]
    fn should_writeSubtypePrefix_when_elementIsSubtype() {
        let derived = ObjectValue::object(
            "F.DERIVED",
            vec![("X", ObjectValue::Number(Decimal::from(1)))],
        );
        let bases = ObjectValue::collection("F.BASES", vec![derived]);

        let image = encode_object(&bases, "F.BASES", &fuzz_catalog(), &fuzz_oids()).unwrap();
        let decoded = round_trip(&bases, "F.BASES");

        assert!(
            image
                .windows(17)
                .any(|window| window[0] == SUBTYPE_PREFIX && window[1..] == [7; 16])
        );
        assert_eq!(
            decoded.elements().unwrap()[0].type_name(),
            Some("F.DERIVED")
        );
    }

    #[test]
    fn should_refuseSubtype_when_embeddedAttributeHoldsIt() {
        let point = ObjectValue::object(
            "F.POINT",
            vec![("BASE", ObjectValue::object("F.DERIVED", vec![]))],
        );

        let error = encode_object(&point, "F.POINT", &fuzz_catalog(), &fuzz_oids()).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn should_refuseValue_when_attributeIsUnknown() {
        let point = ObjectValue::object("F.BASE", vec![("NOPE", ObjectValue::Null)]);

        let error = encode_object(&point, "F.BASE", &fuzz_catalog(), &fuzz_oids()).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Encode);
    }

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

    proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryImage(raw: Vec<u8>) {
            let _ = decode_object(&raw, "APP.POINT", &point_catalog());
            let _ = decode_xml(&raw);
        }
    }
}
