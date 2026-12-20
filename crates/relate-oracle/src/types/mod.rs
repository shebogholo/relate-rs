mod cursor;
mod datetime;
mod float;
mod lob;
mod number;
mod object;
#[cfg(feature = "serde-json")]
mod oson;
mod out;
mod rowid;
mod vector;
#[cfg(feature = "chrono")]
mod with_chrono;
#[cfg(feature = "time")]
mod with_time;
#[cfg(feature = "uuid")]
mod with_uuid;

use std::fmt;

use relate_common::{Decimal, Error, ErrorKind, Interval};

use crate::proto::constants::*;
pub use cursor::RefCursor;
pub use datetime::{TimeZone, Timestamp};
pub(crate) use datetime::{
    decode_interval_ds, decode_interval_ym, decode_timestamp, encode_date, encode_interval_ds,
    encode_interval_ym, encode_timestamp,
};
pub(crate) use float::{
    decode_binary_double, decode_binary_float, encode_binary_double, encode_binary_float,
};
pub use lob::{Lob, LobKind};
pub(crate) use lob::{LobEncoding, decode_text as decode_lob_text, encode_text as encode_lob_text};
pub(crate) use number::{decode_number, encode_number};
pub use object::{
    AttributeKind, CollectionKind, ObjectImage, ObjectType, ObjectValue, OutObject, ScalarKind,
};
pub(crate) use object::{
    MissingType, TypeCatalog, TypeLookup, TypeOids, XML_TYPE, decode_object_with, encode_object,
    object_bind_wire, scalar_kind, toid_for,
};
#[cfg(feature = "serde-json")]
pub(crate) use oson::encode_oson;
pub use out::{InOut, Out, OutValues};
pub(crate) use rowid::{RowidParts, decode_urowid, encode_rowid};
pub(crate) use vector::decode_vector;
pub use vector::{SparseVector, Vector};

const VARCHAR_BUFFER_FACTOR: u32 = 4;
const NULL_BUFFER_CHARS: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OracleType {
    Varchar,
    NVarchar,
    Char,
    NChar,
    Long,
    Number,
    BinaryInteger,
    BinaryFloat,
    BinaryDouble,
    Date,
    Timestamp,
    TimestampTz,
    TimestampLtz,
    IntervalDs,
    IntervalYm,
    Raw,
    LongRaw,
    Rowid,
    Urowid,
    Clob,
    NClob,
    Blob,
    Bfile,
    Boolean,
    Json,
    Vector,
    Cursor,
    Object,
    Unknown(u8),
}

impl OracleType {
    pub fn from_wire(ora_type: u8, csfrm: u8) -> Self {
        let is_national = csfrm == CS_FORM_NCHAR;
        match ora_type {
            ORA_TYPE_VARCHAR if is_national => Self::NVarchar,
            ORA_TYPE_VARCHAR => Self::Varchar,
            ORA_TYPE_CHAR if is_national => Self::NChar,
            ORA_TYPE_CHAR => Self::Char,
            ORA_TYPE_LONG => Self::Long,
            ORA_TYPE_NUMBER => Self::Number,
            ORA_TYPE_BINARY_INTEGER => Self::BinaryInteger,
            ORA_TYPE_BINARY_FLOAT => Self::BinaryFloat,
            ORA_TYPE_BINARY_DOUBLE => Self::BinaryDouble,
            ORA_TYPE_DATE => Self::Date,
            ORA_TYPE_TIMESTAMP => Self::Timestamp,
            ORA_TYPE_TIMESTAMP_TZ => Self::TimestampTz,
            ORA_TYPE_TIMESTAMP_LTZ => Self::TimestampLtz,
            ORA_TYPE_INTERVAL_DS => Self::IntervalDs,
            ORA_TYPE_INTERVAL_YM => Self::IntervalYm,
            ORA_TYPE_RAW => Self::Raw,
            ORA_TYPE_LONG_RAW => Self::LongRaw,
            ORA_TYPE_ROWID => Self::Rowid,
            ORA_TYPE_UROWID => Self::Urowid,
            ORA_TYPE_CLOB if is_national => Self::NClob,
            ORA_TYPE_CLOB => Self::Clob,
            ORA_TYPE_BLOB => Self::Blob,
            ORA_TYPE_BFILE => Self::Bfile,
            ORA_TYPE_BOOLEAN => Self::Boolean,
            ORA_TYPE_JSON => Self::Json,
            ORA_TYPE_VECTOR => Self::Vector,
            ORA_TYPE_CURSOR => Self::Cursor,
            ORA_TYPE_OBJECT => Self::Object,
            other => Self::Unknown(other),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Varchar => "VARCHAR2",
            Self::NVarchar => "NVARCHAR2",
            Self::Char => "CHAR",
            Self::NChar => "NCHAR",
            Self::Long => "LONG",
            Self::Number => "NUMBER",
            Self::BinaryInteger => "BINARY_INTEGER",
            Self::BinaryFloat => "BINARY_FLOAT",
            Self::BinaryDouble => "BINARY_DOUBLE",
            Self::Date => "DATE",
            Self::Timestamp => "TIMESTAMP",
            Self::TimestampTz => "TIMESTAMP WITH TIME ZONE",
            Self::TimestampLtz => "TIMESTAMP WITH LOCAL TIME ZONE",
            Self::IntervalDs => "INTERVAL DAY TO SECOND",
            Self::IntervalYm => "INTERVAL YEAR TO MONTH",
            Self::Raw => "RAW",
            Self::LongRaw => "LONG RAW",
            Self::Rowid => "ROWID",
            Self::Urowid => "UROWID",
            Self::Clob => "CLOB",
            Self::NClob => "NCLOB",
            Self::Blob => "BLOB",
            Self::Bfile => "BFILE",
            Self::Boolean => "BOOLEAN",
            Self::Json => "JSON",
            Self::Vector => "VECTOR",
            Self::Cursor => "REF CURSOR",
            Self::Object => "OBJECT",
            Self::Unknown(_) => "UNKNOWN",
        }
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Self::Varchar
                | Self::NVarchar
                | Self::Char
                | Self::NChar
                | Self::Long
                | Self::Clob
                | Self::NClob
        )
    }

    pub fn is_national(self) -> bool {
        matches!(self, Self::NVarchar | Self::NChar | Self::NClob)
    }

    pub fn is_binary(self) -> bool {
        matches!(self, Self::Raw | Self::LongRaw | Self::Blob)
    }
}

impl fmt::Display for OracleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub(crate) name: String,
    pub(crate) oracle_type: OracleType,
    pub(crate) precision: i8,
    pub(crate) scale: i8,
    pub(crate) max_size: u32,
    pub(crate) is_nullable: bool,
    pub(crate) is_locator: bool,
    pub(crate) type_name: Option<String>,
}

impl Column {
    pub fn type_name(&self) -> Option<&str> {
        self.type_name.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn oracle_type(&self) -> OracleType {
        self.oracle_type
    }

    pub fn precision(&self) -> i8 {
        self.precision
    }

    pub fn scale(&self) -> i8 {
        self.scale
    }

    pub fn max_size(&self) -> u32 {
        self.max_size
    }

    pub fn is_nullable(&self) -> bool {
        self.is_nullable
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EncodeContext {
    pub(crate) supports_boolean: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BindValue {
    pub(crate) ora_type: u8,
    pub(crate) csfrm: u8,
    pub(crate) buffer_size: u32,
    pub(crate) data: Option<Vec<u8>>,
    pub(crate) is_preencoded: bool,
    pub(crate) object: Option<Box<ObjectBind>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ObjectBind {
    pub(crate) type_name: String,
    pub(crate) value: Option<ObjectValue>,
    pub(crate) type_oid: Vec<u8>,
    pub(crate) version: u32,
}

impl ObjectBind {
    pub(crate) fn is_resolved(&self) -> bool {
        !self.type_oid.is_empty()
    }
}

impl BindValue {
    pub(crate) fn new(ora_type: u8, csfrm: u8, buffer_size: u32, data: Option<Vec<u8>>) -> Self {
        Self {
            ora_type,
            csfrm,
            buffer_size,
            data,
            is_preencoded: false,
            object: None,
        }
    }

    pub(crate) fn preencoded(ora_type: u8, wire: Vec<u8>) -> Self {
        Self {
            ora_type,
            csfrm: 0,
            buffer_size: 0,
            data: Some(wire),
            is_preencoded: true,
            object: None,
        }
    }

    pub(crate) fn needs_resolution(&self) -> bool {
        self.object
            .as_deref()
            .is_some_and(|object| !object.is_resolved())
    }

    pub(crate) fn object(type_name: String, value: Option<ObjectValue>) -> Self {
        Self {
            ora_type: ORA_TYPE_OBJECT,
            csfrm: 0,
            buffer_size: 0,
            data: None,
            is_preencoded: true,
            object: Some(Box::new(ObjectBind {
                type_name,
                value,
                type_oid: Vec::new(),
                version: 0,
            })),
        }
    }

    pub(crate) fn null_varchar() -> Self {
        Self::new(
            ORA_TYPE_VARCHAR,
            CS_FORM_IMPLICIT,
            NULL_BUFFER_CHARS * VARCHAR_BUFFER_FACTOR,
            None,
        )
    }

    fn text(value: &str) -> Self {
        let len = (value.len() as u32).max(NULL_BUFFER_CHARS);
        Self::new(
            ORA_TYPE_VARCHAR,
            CS_FORM_IMPLICIT,
            len.saturating_mul(VARCHAR_BUFFER_FACTOR),
            Some(value.as_bytes().to_vec()),
        )
    }

    fn raw(value: &[u8]) -> Self {
        let len = (value.len() as u32).max(1);
        Self::new(ORA_TYPE_RAW, 0, len, Some(value.to_vec()))
    }

    fn number(value: &Decimal) -> Result<Self, Error> {
        Ok(Self::new(
            ORA_TYPE_NUMBER,
            0,
            TYPE_SIZE_NUMBER,
            Some(encode_number(value)?),
        ))
    }

    pub(crate) fn is_long(&self, max_string_size: u32) -> bool {
        match self.ora_type {
            ORA_TYPE_JSON | ORA_TYPE_VECTOR => false,
            ORA_TYPE_VARCHAR | ORA_TYPE_CHAR => self.buffer_size > max_string_size,
            ORA_TYPE_LONG | ORA_TYPE_LONG_RAW => true,
            _ => self.buffer_size > max_string_size,
        }
    }
}

pub trait ToSql: fmt::Debug + Sync {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error>;
}

impl Column {
    pub(crate) fn for_bind(name: &str, bind: &BindValue) -> Self {
        Self {
            name: name.to_ascii_uppercase(),
            oracle_type: OracleType::from_wire(bind.ora_type, bind.csfrm),
            precision: 0,
            scale: 0,
            max_size: bind.buffer_size,
            is_nullable: true,
            is_locator: out::is_locator_type(bind.ora_type),
            type_name: None,
        }
    }
}

pub(crate) fn check_supported<T: FromSql>(column: &Column) -> Result<(), Error> {
    match column.oracle_type {
        OracleType::Object if T::accepts_object() => Ok(()),
        OracleType::Object | OracleType::Unknown(_) => Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "column {} has a type relate cannot decode into this Rust type ({:?}); decode objects as ObjectImage and XMLTYPE as String",
                column.name, column.oracle_type
            ),
        )
        .with_connection_usable(true)),
        _ => Ok(()),
    }
}

pub trait FromSql: Sized {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error>;

    fn accepts_locator() -> bool {
        false
    }

    fn accepts_object() -> bool {
        false
    }
}

pub(crate) fn check_locator<T: FromSql>(column: &Column) -> Result<(), Error> {
    if column.is_locator && !T::accepts_locator() {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "column {} was fetched as a LOB locator; decode it as Lob and read it with the connection",
                column.name
            ),
        )
        .with_connection_usable(true));
    }
    Ok(())
}

fn require<'a>(column: &Column, raw: Option<&'a [u8]>) -> Result<&'a [u8], Error> {
    raw.ok_or_else(|| {
        Error::decode(format!(
            "column {} is NULL; decode it as Option<T> to accept NULL values",
            column.name
        ))
    })
}

fn mismatch(column: &Column, target: &str) -> Error {
    Error::new(
        ErrorKind::Decode,
        format!(
            "column {} of type {} cannot be decoded as {target}",
            column.name, column.oracle_type
        ),
    )
    .with_connection_usable(true)
}

pub(crate) fn decode_text(column: &Column, raw: &[u8]) -> Result<String, Error> {
    if column.oracle_type.is_national() {
        return decode_utf16(raw).ok_or_else(|| {
            Error::decode(format!("column {} holds invalid UTF-16 text", column.name))
        });
    }
    std::str::from_utf8(raw).map(str::to_owned).map_err(|_| {
        Error::decode(format!(
            "column {} holds text that is not valid UTF-8",
            column.name
        ))
    })
}

fn decode_utf16(raw: &[u8]) -> Option<String> {
    let (pairs, rest) = raw.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).ok()
}

fn decode_decimal(column: &Column, raw: &[u8]) -> Result<Decimal, Error> {
    match column.oracle_type {
        OracleType::Number | OracleType::BinaryInteger => decode_number(raw),
        OracleType::Varchar | OracleType::Char | OracleType::Long => decode_text(column, raw)?
            .trim()
            .parse()
            .map_err(|_| mismatch(column, "Decimal")),
        _ => Err(mismatch(column, "Decimal")),
    }
}

impl<T: FromSql> FromSql for Option<T> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match raw {
            None => Ok(None),
            Some(_) => T::from_sql(column, raw).map(Some),
        }
    }

    fn accepts_locator() -> bool {
        T::accepts_locator()
    }

    fn accepts_object() -> bool {
        T::accepts_object()
    }
}

impl FromSql for String {
    fn accepts_object() -> bool {
        true
    }

    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::Object if object::is_xml_column(column) => object::decode_xml(raw),
            OracleType::Object => Err(Error::new(
                ErrorKind::Unsupported,
                format!(
                    "column {} is an object type; decode it as ObjectImage",
                    column.name
                ),
            )
            .with_connection_usable(true)),
            kind if kind.is_text() => decode_text(column, raw),
            OracleType::Rowid | OracleType::Urowid => decode_text(column, raw),
            OracleType::Number | OracleType::BinaryInteger => Ok(decode_number(raw)?.to_string()),
            _ => Err(mismatch(column, "String")),
        }
    }
}

impl FromSql for Vec<u8> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        if column.oracle_type.is_binary() {
            Ok(raw.to_vec())
        } else {
            Err(mismatch(column, "Vec<u8>"))
        }
    }
}

impl FromSql for Decimal {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        decode_decimal(column, require(column, raw)?)
    }
}

#[cfg(feature = "rust-decimal")]
impl FromSql for rust_decimal::Decimal {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        rust_decimal::Decimal::try_from(&Decimal::from_sql(column, raw)?)
    }
}

macro_rules! integer_from_sql {
    ($($ty:ty),*) => {$(
        impl FromSql for $ty {
            fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
                let decimal = decode_decimal(column, require(column, raw)?)?;
                <$ty>::try_from(&decimal).map_err(|_| {
                    Error::decode(format!(
                        "column {} value {decimal} does not fit in {}",
                        column.name,
                        stringify!($ty)
                    ))
                })
            }
        }
    )*};
}

integer_from_sql!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

impl FromSql for f64 {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::BinaryDouble => decode_binary_double(raw),
            OracleType::BinaryFloat => decode_binary_float(raw).map(f64::from),
            _ => Err(mismatch(
                column,
                "f64 (use Decimal or Float for NUMBER columns)",
            )),
        }
    }
}

impl FromSql for f32 {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::BinaryFloat => decode_binary_float(raw),
            _ => Err(mismatch(column, "f32")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Float(pub f64);

impl FromSql for Float {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::Number | OracleType::BinaryInteger => {
                Ok(Self(decode_number(raw)?.to_f64_lossy()))
            }
            OracleType::BinaryDouble => decode_binary_double(raw).map(Self),
            OracleType::BinaryFloat => decode_binary_float(raw).map(|value| Self(f64::from(value))),
            _ => Err(mismatch(column, "Float")),
        }
    }
}

impl FromSql for bool {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::Boolean => Ok(raw.first() == Some(&1)),
            OracleType::Number | OracleType::BinaryInteger => {
                let value = decode_number(raw)?;
                match u8::try_from(&value) {
                    Ok(0) => Ok(false),
                    Ok(1) => Ok(true),
                    _ => Err(Error::decode(format!(
                        "column {} value {value} is not 0 or 1 and cannot be decoded as bool",
                        column.name
                    ))),
                }
            }
            _ => Err(mismatch(column, "bool")),
        }
    }
}

impl FromSql for Timestamp {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::Date
            | OracleType::Timestamp
            | OracleType::TimestampTz
            | OracleType::TimestampLtz => decode_timestamp(raw),
            _ => Err(mismatch(column, "Timestamp")),
        }
    }
}

impl FromSql for Interval {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let raw = require(column, raw)?;
        match column.oracle_type {
            OracleType::IntervalDs => decode_interval_ds(raw),
            OracleType::IntervalYm => decode_interval_ym(raw),
            _ => Err(mismatch(column, "Interval")),
        }
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        match self {
            Some(value) => value.to_sql(context),
            None => Ok(BindValue::null_varchar()),
        }
    }
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        (**self).to_sql(context)
    }
}

impl ToSql for str {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::text(self))
    }
}

impl ToSql for String {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::text(self))
    }
}

impl ToSql for [u8] {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::raw(self))
    }
}

impl ToSql for Vec<u8> {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::raw(self))
    }
}

impl ToSql for Decimal {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        BindValue::number(self)
    }
}

#[cfg(feature = "rust-decimal")]
impl ToSql for rust_decimal::Decimal {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        BindValue::number(&Decimal::from(*self))
    }
}

macro_rules! integer_to_sql {
    ($($ty:ty),*) => {$(
        impl ToSql for $ty {
            fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
                BindValue::number(&Decimal::from(*self))
            }
        }
    )*};
}

integer_to_sql!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

impl ToSql for f64 {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::new(
            ORA_TYPE_BINARY_DOUBLE,
            0,
            TYPE_SIZE_BINARY_DOUBLE,
            Some(encode_binary_double(*self)),
        ))
    }
}

impl ToSql for f32 {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::new(
            ORA_TYPE_BINARY_FLOAT,
            0,
            TYPE_SIZE_BINARY_FLOAT,
            Some(encode_binary_float(*self)),
        ))
    }
}

impl ToSql for bool {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        if context.supports_boolean {
            let data = if *self { vec![1, 1] } else { vec![0] };
            return Ok(BindValue::new(
                ORA_TYPE_BOOLEAN,
                0,
                TYPE_SIZE_BOOLEAN,
                Some(data),
            ));
        }
        BindValue::number(&Decimal::from(u8::from(*self)))
    }
}

impl ToSql for Timestamp {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        match self.time_zone {
            Some(TimeZone::Offset(_)) => Ok(BindValue::new(
                ORA_TYPE_TIMESTAMP_TZ,
                0,
                TYPE_SIZE_TIMESTAMP_TZ,
                Some(encode_timestamp(self)?),
            )),
            Some(TimeZone::Region(_)) => Err(Error::encode(
                "binding a timestamp with a named time zone region is not supported: use an offset",
            )),
            None => Ok(BindValue::new(
                ORA_TYPE_TIMESTAMP,
                0,
                TYPE_SIZE_TIMESTAMP,
                Some(encode_timestamp(self)?),
            )),
        }
    }
}

impl ToSql for Interval {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        if self.months != 0 {
            return Ok(BindValue::new(
                ORA_TYPE_INTERVAL_YM,
                0,
                TYPE_SIZE_INTERVAL_YM,
                Some(encode_interval_ym(self)?),
            ));
        }
        Ok(BindValue::new(
            ORA_TYPE_INTERVAL_DS,
            0,
            TYPE_SIZE_INTERVAL_DS,
            Some(encode_interval_ds(self)?),
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date(pub Timestamp);

impl ToSql for Date {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        Ok(BindValue::new(
            ORA_TYPE_DATE,
            0,
            TYPE_SIZE_DATE,
            Some(encode_date(&self.0)?),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NString(pub String);

impl ToSql for NString {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        let data: Vec<u8> = self.0.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let chars = (self.0.chars().count() as u32).max(NULL_BUFFER_CHARS);
        Ok(BindValue::new(
            ORA_TYPE_VARCHAR,
            CS_FORM_NCHAR,
            chars.saturating_mul(VARCHAR_BUFFER_FACTOR),
            Some(data),
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Text(String),
    Bytes(Vec<u8>),
    Number(Decimal),
    BinaryFloat(f32),
    BinaryDouble(f64),
    Boolean(bool),
    Timestamp(Timestamp),
    Interval(Interval),
    Rowid(String),
}

impl FromSql for Value {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let Some(bytes) = raw else {
            return Ok(Self::Null);
        };
        Ok(match column.oracle_type {
            OracleType::Number | OracleType::BinaryInteger => Self::Number(decode_number(bytes)?),
            OracleType::BinaryFloat => Self::BinaryFloat(decode_binary_float(bytes)?),
            OracleType::BinaryDouble => Self::BinaryDouble(decode_binary_double(bytes)?),
            OracleType::Boolean => Self::Boolean(bool::from_sql(column, raw)?),
            OracleType::Date
            | OracleType::Timestamp
            | OracleType::TimestampTz
            | OracleType::TimestampLtz => Self::Timestamp(decode_timestamp(bytes)?),
            OracleType::IntervalDs | OracleType::IntervalYm => {
                Self::Interval(Interval::from_sql(column, raw)?)
            }
            OracleType::Rowid | OracleType::Urowid => Self::Rowid(decode_text(column, bytes)?),
            kind if kind.is_text() => Self::Text(decode_text(column, bytes)?),
            kind if kind.is_binary() => Self::Bytes(bytes.to_vec()),
            other => {
                return Err(Error::new(
                    ErrorKind::Unsupported,
                    format!(
                        "column {} has type {other}, which cannot be decoded yet",
                        column.name
                    ),
                ));
            }
        })
    }
}

impl ToSql for Value {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        match self {
            Self::Null => Ok(BindValue::null_varchar()),
            Self::Text(text) => text.to_sql(context),
            Self::Bytes(bytes) => bytes.to_sql(context),
            Self::Number(number) => number.to_sql(context),
            Self::BinaryFloat(value) => value.to_sql(context),
            Self::BinaryDouble(value) => value.to_sql(context),
            Self::Boolean(value) => value.to_sql(context),
            Self::Timestamp(value) => value.to_sql(context),
            Self::Interval(value) => value.to_sql(context),
            Self::Rowid(rowid) => Ok(BindValue::new(
                ORA_TYPE_VARCHAR,
                CS_FORM_IMPLICIT,
                MAX_UROWID_LENGTH,
                Some(rowid.as_bytes().to_vec()),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(oracle_type: OracleType) -> Column {
        Column {
            name: "C".into(),
            oracle_type,
            precision: 0,
            scale: 0,
            max_size: 0,
            is_nullable: true,
            is_locator: false,
            type_name: None,
        }
    }

    #[test]
    fn should_failDecode_when_valueDoesNotFitInteger() {
        let raw = encode_number(&Decimal::from(300)).unwrap();

        let result = u8::from_sql(&column(OracleType::Number), Some(&raw));

        assert!(result.is_err());
        assert_eq!(
            u16::from_sql(&column(OracleType::Number), Some(&raw)).unwrap(),
            300
        );
    }

    #[test]
    fn should_refuseFloat_when_columnIsNumber() {
        let raw = encode_number(&Decimal::from(1)).unwrap();

        assert!(f64::from_sql(&column(OracleType::Number), Some(&raw)).is_err());
        assert_eq!(
            Float::from_sql(&column(OracleType::Number), Some(&raw)).unwrap(),
            Float(1.0)
        );
    }

    #[test]
    fn should_returnError_when_nullDecodedAsNonOption() {
        assert!(i64::from_sql(&column(OracleType::Number), None).is_err());
        assert_eq!(
            Option::<i64>::from_sql(&column(OracleType::Number), None).unwrap(),
            None
        );
    }

    #[test]
    fn should_decodeUtf16_when_columnIsNational() {
        let raw: Vec<u8> = "héllo".encode_utf16().flat_map(u16::to_be_bytes).collect();

        assert_eq!(
            String::from_sql(&column(OracleType::NVarchar), Some(&raw)).unwrap(),
            "héllo"
        );
    }

    #[test]
    fn should_bindBooleanAsNumber_when_serverLacksBoolean() {
        let context = EncodeContext {
            supports_boolean: false,
        };

        let bound = true.to_sql(&context).unwrap();

        assert_eq!(bound.ora_type, ORA_TYPE_NUMBER);
    }
}
