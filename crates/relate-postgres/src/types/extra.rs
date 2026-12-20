#[cfg(any(feature = "uuid", feature = "serde-json", feature = "rust-decimal"))]
use bytes::{BufMut, BytesMut};
#[cfg(any(feature = "uuid", feature = "serde-json", feature = "rust-decimal"))]
use relate_common::Error;

#[cfg(any(feature = "uuid", feature = "serde-json", feature = "rust-decimal"))]
use super::{Encoded, Format, FromSql, SqlValue, ToSql, Type, encode_mismatch};

#[cfg(feature = "uuid")]
impl<'a> FromSql<'a> for uuid::Uuid {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.binary(&[Type::UUID], "Uuid")?;
        uuid::Uuid::from_slice(raw).map_err(|_| value.invalid("uuid is not 16 bytes"))
    }
}

#[cfg(feature = "uuid")]
impl ToSql for uuid::Uuid {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::UUID {
            return Err(encode_mismatch("Uuid", ty));
        }
        out.put_slice(self.as_bytes());
        Ok(Encoded::Value(Format::Binary))
    }
}

#[cfg(feature = "serde-json")]
impl<'a> FromSql<'a> for serde_json::Value {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.binary(&[Type::JSON, Type::JSONB], "serde_json::Value")?;
        let text = if value.ty() == Type::JSONB {
            super::builtin::strip_jsonb_version(&value, raw)?
        } else {
            raw
        };
        serde_json::from_slice(text)
            .map_err(|error| value.invalid(&format!("invalid JSON: {error}")))
    }
}

#[cfg(feature = "serde-json")]
impl ToSql for serde_json::Value {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match ty {
            Type::JSONB => out.put_u8(super::builtin::JSONB_VERSION),
            Type::JSON => {}
            _ => return Err(encode_mismatch("serde_json::Value", ty)),
        }
        let mut writer = out.writer();
        serde_json::to_writer(&mut writer, self)
            .map_err(|error| Error::encode(format!("cannot serialize JSON: {error}")))?;
        Ok(Encoded::Value(Format::Binary))
    }
}

#[cfg(feature = "rust-decimal")]
impl<'a> FromSql<'a> for rust_decimal::Decimal {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let exact = relate_common::Decimal::from_sql(value)?;
        rust_decimal::Decimal::try_from(&exact)
    }
}

#[cfg(feature = "rust-decimal")]
impl ToSql for rust_decimal::Decimal {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        relate_common::Decimal::from(*self).to_sql(ty, out)
    }
}
