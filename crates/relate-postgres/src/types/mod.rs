mod array;
mod builtin;
#[cfg(feature = "chrono")]
mod chrono;
mod extra;
mod numeric;
#[cfg(feature = "time")]
mod time;

use std::fmt;

use bytes::BytesMut;
use relate_common::Error;

pub use crate::proto::frontend::{Encoded, Format};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Type(u32);

macro_rules! known_types {
    ($($name:ident = $oid:literal, $text:literal, $element:expr;)*) => {
        impl Type {
            $(pub const $name: Type = Type($oid);)*

            pub fn name(self) -> &'static str {
                match self.0 {
                    $($oid => $text,)*
                    _ => "unknown",
                }
            }

            pub fn element(self) -> Option<Type> {
                match self.0 {
                    $($oid => $element,)*
                    _ => None,
                }
            }

            pub fn is_known(self) -> bool {
                matches!(self.0, $($oid)|*)
            }
        }
    };
}

known_types! {
    BOOL = 16, "bool", None;
    BYTEA = 17, "bytea", None;
    CHAR = 18, "char", None;
    NAME = 19, "name", None;
    INT8 = 20, "int8", None;
    INT2 = 21, "int2", None;
    INT4 = 23, "int4", None;
    TEXT = 25, "text", None;
    OID = 26, "oid", None;
    JSON = 114, "json", None;
    FLOAT4 = 700, "float4", None;
    FLOAT8 = 701, "float8", None;
    UNKNOWN = 705, "unknown", None;
    BPCHAR = 1042, "bpchar", None;
    VARCHAR = 1043, "varchar", None;
    DATE = 1082, "date", None;
    TIME = 1083, "time", None;
    TIMESTAMP = 1114, "timestamp", None;
    TIMESTAMPTZ = 1184, "timestamptz", None;
    INTERVAL = 1186, "interval", None;
    NUMERIC = 1700, "numeric", None;
    UUID = 2950, "uuid", None;
    JSONB = 3802, "jsonb", None;
    VOID = 2278, "void", None;
    JSON_ARRAY = 199, "_json", Some(Type::JSON);
    BOOL_ARRAY = 1000, "_bool", Some(Type::BOOL);
    BYTEA_ARRAY = 1001, "_bytea", Some(Type::BYTEA);
    CHAR_ARRAY = 1002, "_char", Some(Type::CHAR);
    NAME_ARRAY = 1003, "_name", Some(Type::NAME);
    INT2_ARRAY = 1005, "_int2", Some(Type::INT2);
    INT4_ARRAY = 1007, "_int4", Some(Type::INT4);
    TEXT_ARRAY = 1009, "_text", Some(Type::TEXT);
    BPCHAR_ARRAY = 1014, "_bpchar", Some(Type::BPCHAR);
    VARCHAR_ARRAY = 1015, "_varchar", Some(Type::VARCHAR);
    INT8_ARRAY = 1016, "_int8", Some(Type::INT8);
    FLOAT4_ARRAY = 1021, "_float4", Some(Type::FLOAT4);
    FLOAT8_ARRAY = 1022, "_float8", Some(Type::FLOAT8);
    OID_ARRAY = 1028, "_oid", Some(Type::OID);
    TIMESTAMP_ARRAY = 1115, "_timestamp", Some(Type::TIMESTAMP);
    DATE_ARRAY = 1182, "_date", Some(Type::DATE);
    TIME_ARRAY = 1183, "_time", Some(Type::TIME);
    TIMESTAMPTZ_ARRAY = 1185, "_timestamptz", Some(Type::TIMESTAMPTZ);
    INTERVAL_ARRAY = 1187, "_interval", Some(Type::INTERVAL);
    NUMERIC_ARRAY = 1231, "_numeric", Some(Type::NUMERIC);
    UUID_ARRAY = 2951, "_uuid", Some(Type::UUID);
    JSONB_ARRAY = 3807, "_jsonb", Some(Type::JSONB);
}

impl Type {
    pub const fn from_oid(oid: u32) -> Self {
        Self(oid)
    }

    pub const fn oid(self) -> u32 {
        self.0
    }

    pub fn is_text_like(self) -> bool {
        matches!(
            self,
            Self::TEXT | Self::VARCHAR | Self::BPCHAR | Self::NAME | Self::UNKNOWN
        )
    }

    pub fn result_format(self) -> Format {
        if self.is_known() && self != Self::VOID {
            Format::Binary
        } else {
            Format::Text
        }
    }
}

impl fmt::Debug for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.name(), self.0)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_known() {
            f.write_str(self.name())
        } else {
            write!(f, "oid {}", self.0)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SqlValue<'a> {
    ty: Type,
    format: Format,
    raw: Option<&'a [u8]>,
    column: &'a str,
}

impl<'a> SqlValue<'a> {
    pub fn new(ty: Type, format: Format, raw: Option<&'a [u8]>, column: &'a str) -> Self {
        Self {
            ty,
            format,
            raw,
            column,
        }
    }

    pub fn ty(&self) -> Type {
        self.ty
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn raw(&self) -> Option<&'a [u8]> {
        self.raw
    }

    pub fn is_null(&self) -> bool {
        self.raw.is_none()
    }

    pub fn column(&self) -> &'a str {
        self.column
    }

    pub fn binary(&self, accepted: &[Type], rust_type: &str) -> Result<&'a [u8], Error> {
        let raw = self.non_null(rust_type)?;
        if !accepted.contains(&self.ty) || self.format != Format::Binary {
            return Err(self.mismatch(rust_type));
        }
        Ok(raw)
    }

    pub fn non_null(&self, rust_type: &str) -> Result<&'a [u8], Error> {
        self.raw.ok_or_else(|| {
            Error::decode(format!(
                "column {:?} is NULL and cannot be decoded into {rust_type}; use Option<{rust_type}>",
                self.column
            ))
        })
    }

    pub fn mismatch(&self, rust_type: &str) -> Error {
        Error::decode(format!(
            "column {:?} of type {} cannot be decoded into {rust_type}",
            self.column, self.ty
        ))
    }

    pub fn invalid(&self, reason: &str) -> Error {
        Error::decode(format!(
            "column {:?} of type {}: {reason}",
            self.column, self.ty
        ))
    }
}

pub trait FromSql<'a>: Sized {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error>;
}

pub trait ToSql: Sync {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error>;
}

pub(crate) fn encode_mismatch(rust_type: &str, ty: Type) -> Error {
    Error::encode(format!(
        "a {rust_type} cannot be sent as a parameter of type {ty}"
    ))
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Option<T> {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        if value.is_null() {
            return Ok(None);
        }
        T::from_sql(value).map(Some)
    }
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match self {
            Some(value) => value.to_sql(ty, out),
            None => Ok(Encoded::Null),
        }
    }
}

impl<T: ToSql + ?Sized> ToSql for &T {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        (**self).to_sql(ty, out)
    }
}

impl<T: ToSql + ?Sized + Send> ToSql for Box<T> {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        (**self).to_sql(ty, out)
    }
}

pub(crate) fn fixed<const N: usize>(value: &SqlValue<'_>, raw: &[u8]) -> Result<[u8; N], Error> {
    raw.try_into()
        .map_err(|_| value.invalid(&format!("expected {N} bytes, got {}", raw.len())))
}
