use bytes::{BufMut, BytesMut};
use relate_common::{Decimal, Error, Interval};

use super::numeric::{decode_numeric, encode_numeric};
use super::{Encoded, Format, FromSql, SqlValue, ToSql, Type, encode_mismatch, fixed};

const INTEGER_TYPES: &[Type] = &[Type::INT2, Type::INT4, Type::INT8, Type::OID];
const MAX_EXACT_F64_INTEGER: u128 = 1 << 53;
const MAX_EXACT_F32_INTEGER: u128 = 1 << 24;
const BINARY: Encoded = Encoded::Value(Format::Binary);
const NANOS_PER_MICRO: i64 = 1_000;

impl<'a> FromSql<'a> for bool {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.binary(&[Type::BOOL], "bool")?;
        match raw {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(value.invalid("boolean value is not a single 0 or 1 byte")),
        }
    }
}

impl ToSql for bool {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::BOOL {
            return Err(encode_mismatch("bool", ty));
        }
        out.put_u8(u8::from(*self));
        Ok(BINARY)
    }
}

fn decode_integer(value: &SqlValue<'_>, rust_type: &str) -> Result<i128, Error> {
    if value.ty() == Type::NUMERIC {
        let decimal = decode_numeric(value, value.binary(&[Type::NUMERIC], rust_type)?)?;
        return i128::try_from(&decimal)
            .map_err(|_| value.invalid(&format!("{decimal} does not fit in {rust_type}")));
    }
    let raw = value.binary(INTEGER_TYPES, rust_type)?;
    Ok(match value.ty() {
        Type::INT2 => i128::from(i16::from_be_bytes(fixed(value, raw)?)),
        Type::INT4 => i128::from(i32::from_be_bytes(fixed(value, raw)?)),
        Type::OID => i128::from(u32::from_be_bytes(fixed(value, raw)?)),
        _ => i128::from(i64::from_be_bytes(fixed(value, raw)?)),
    })
}

fn encode_integer(
    value: i128,
    ty: Type,
    out: &mut BytesMut,
    rust_type: &str,
) -> Result<Encoded, Error> {
    let out_of_range = || {
        Error::encode(format!(
            "{rust_type} value {value} does not fit in a parameter of type {ty}"
        ))
    };
    match ty {
        Type::INT2 => out.put_i16(i16::try_from(value).map_err(|_| out_of_range())?),
        Type::INT4 => out.put_i32(i32::try_from(value).map_err(|_| out_of_range())?),
        Type::INT8 => out.put_i64(i64::try_from(value).map_err(|_| out_of_range())?),
        Type::OID => out.put_u32(u32::try_from(value).map_err(|_| out_of_range())?),
        Type::NUMERIC => encode_numeric(&Decimal::from(value), out)?,
        Type::FLOAT8 if value.unsigned_abs() <= MAX_EXACT_F64_INTEGER => out.put_f64(value as f64),
        Type::FLOAT4 if value.unsigned_abs() <= MAX_EXACT_F32_INTEGER => out.put_f32(value as f32),
        Type::FLOAT8 | Type::FLOAT4 => return Err(out_of_range()),
        _ => return Err(encode_mismatch(rust_type, ty)),
    }
    Ok(BINARY)
}

macro_rules! integer_codec {
    ($($ty:ty),*) => {$(
        impl<'a> FromSql<'a> for $ty {
            fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
                let wide = decode_integer(&value, stringify!($ty))?;
                <$ty>::try_from(wide).map_err(|_| value.invalid(&format!("{wide} does not fit in {}", stringify!($ty))))
            }
        }

        impl ToSql for $ty {
            fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
                encode_integer(i128::from(*self), ty, out, stringify!($ty))
            }
        }
    )*};
}

integer_codec!(i8, i16, i32, i64, u16, u32, u64);

impl<'a> FromSql<'a> for i128 {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        decode_integer(&value, "i128")
    }
}

impl ToSql for i128 {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        encode_integer(*self, ty, out, "i128")
    }
}

impl<'a> FromSql<'a> for f64 {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.binary(&[Type::FLOAT8, Type::FLOAT4], "f64")?;
        if value.ty() == Type::FLOAT4 {
            return Ok(f64::from(f32::from_be_bytes(fixed(&value, raw)?)));
        }
        Ok(f64::from_be_bytes(fixed(&value, raw)?))
    }
}

impl<'a> FromSql<'a> for f32 {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.binary(&[Type::FLOAT4], "f32")?;
        Ok(f32::from_be_bytes(fixed(&value, raw)?))
    }
}

fn is_exact_f32(value: f64) -> bool {
    value.is_nan() || f64::from(value as f32) == value
}

impl ToSql for f64 {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match ty {
            Type::FLOAT8 => out.put_f64(*self),
            Type::FLOAT4 if is_exact_f32(*self) => out.put_f32(*self as f32),
            Type::FLOAT4 => {
                return Err(Error::encode(format!(
                    "f64 value {self} cannot be stored exactly in float4"
                )));
            }
            _ => return Err(encode_mismatch("f64", ty)),
        }
        Ok(BINARY)
    }
}

impl ToSql for f32 {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match ty {
            Type::FLOAT4 => out.put_f32(*self),
            Type::FLOAT8 => out.put_f64(f64::from(*self)),
            _ => return Err(encode_mismatch("f32", ty)),
        }
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for &'a str {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.non_null("&str")?;
        let text = match (value.format(), value.ty()) {
            (Format::Text, _) => raw,
            (Format::Binary, ty) if ty.is_text_like() || ty == Type::JSON => raw,
            (Format::Binary, Type::CHAR) => raw,
            (Format::Binary, Type::JSONB) => strip_jsonb_version(&value, raw)?,
            _ => return Err(value.mismatch("&str")),
        };
        std::str::from_utf8(text).map_err(|_| value.invalid("text is not valid UTF-8"))
    }
}

impl<'a> FromSql<'a> for String {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        <&str>::from_sql(value).map(str::to_owned)
    }
}

pub(crate) const JSONB_VERSION: u8 = 1;

pub(crate) fn strip_jsonb_version<'a>(
    value: &SqlValue<'_>,
    raw: &'a [u8],
) -> Result<&'a [u8], Error> {
    match raw.split_first() {
        Some((&JSONB_VERSION, rest)) => Ok(rest),
        _ => Err(value.invalid("unsupported jsonb binary version")),
    }
}

impl ToSql for str {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match ty {
            Type::BYTEA => return Err(encode_mismatch("&str", ty)),
            Type::JSONB => {
                out.put_u8(JSONB_VERSION);
                out.put_slice(self.as_bytes());
                return Ok(BINARY);
            }
            _ => out.put_slice(self.as_bytes()),
        }
        if ty.is_text_like() || ty == Type::JSON {
            Ok(BINARY)
        } else {
            Ok(Encoded::Value(Format::Text))
        }
    }
}

impl ToSql for String {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        self.as_str().to_sql(ty, out)
    }
}

impl<'a> FromSql<'a> for &'a [u8] {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        value.binary(&[Type::BYTEA], "&[u8]")
    }
}

impl<'a> FromSql<'a> for Vec<u8> {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        <&[u8]>::from_sql(value).map(<[u8]>::to_vec)
    }
}

impl<'a> FromSql<'a> for bytes::Bytes {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        <&[u8]>::from_sql(value).map(bytes::Bytes::copy_from_slice)
    }
}

impl ToSql for [u8] {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::BYTEA {
            return Err(encode_mismatch("&[u8]", ty));
        }
        out.put_slice(self);
        Ok(BINARY)
    }
}

impl ToSql for Vec<u8> {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        self.as_slice().to_sql(ty, out)
    }
}

impl ToSql for bytes::Bytes {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        self.as_ref().to_sql(ty, out)
    }
}

impl<'a> FromSql<'a> for Interval {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw: [u8; 16] = fixed(&value, value.binary(&[Type::INTERVAL], "Interval")?)?;
        let [
            m0,
            m1,
            m2,
            m3,
            m4,
            m5,
            m6,
            m7,
            d0,
            d1,
            d2,
            d3,
            n0,
            n1,
            n2,
            n3,
        ] = raw;
        let micros = i64::from_be_bytes([m0, m1, m2, m3, m4, m5, m6, m7]);
        let nanoseconds = micros
            .checked_mul(NANOS_PER_MICRO)
            .ok_or_else(|| value.invalid("interval time part is out of range"))?;
        Ok(Interval::new(
            i32::from_be_bytes([n0, n1, n2, n3]),
            i32::from_be_bytes([d0, d1, d2, d3]),
            nanoseconds,
        ))
    }
}

impl ToSql for Interval {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::INTERVAL {
            return Err(encode_mismatch("Interval", ty));
        }
        if self.nanoseconds % NANOS_PER_MICRO != 0 {
            return Err(Error::encode(
                "interval has sub-microsecond precision, which PostgreSQL would lose; round it to microseconds first",
            ));
        }
        out.put_i64(self.nanoseconds / NANOS_PER_MICRO);
        out.put_i32(self.days);
        out.put_i32(self.months);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for Decimal {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        if value.ty() == Type::NUMERIC {
            return decode_numeric(&value, value.binary(&[Type::NUMERIC], "Decimal")?);
        }
        decode_integer(&value, "Decimal").map(Decimal::from)
    }
}

impl ToSql for Decimal {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        match ty {
            Type::NUMERIC => {
                encode_numeric(self, out)?;
                Ok(BINARY)
            }
            Type::INT2 | Type::INT4 | Type::INT8 => {
                let integer = i128::try_from(self).map_err(|_| {
                    Error::encode(format!(
                        "decimal {self} is not an integer that fits in {ty}"
                    ))
                })?;
                encode_integer(integer, ty, out, "Decimal")
            }
            _ => Err(encode_mismatch("Decimal", ty)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_refuseWithoutOverflow_when_minimumI128SentAsFloat() {
        let mut out = BytesMut::new();

        let as_double = i128::MIN.to_sql(Type::FLOAT8, &mut out);
        let as_real = i128::MIN.to_sql(Type::FLOAT4, &mut out);

        assert!(as_double.is_err());
        assert!(as_real.is_err());
    }

    #[test]
    fn should_encodeExactly_when_integerFitsFloat() {
        let mut out = BytesMut::new();

        (-(1i128 << 53)).to_sql(Type::FLOAT8, &mut out).unwrap();

        assert_eq!(
            f64::from_be_bytes(out[..].try_into().unwrap()),
            -(2f64.powi(53))
        );
    }

    #[test]
    fn should_roundTripMinimum_when_i128SentAsNumeric() {
        let mut out = BytesMut::new();

        i128::MIN.to_sql(Type::NUMERIC, &mut out).unwrap();
        let decoded = i128::from_sql(SqlValue::new(
            Type::NUMERIC,
            Format::Binary,
            Some(&out),
            "n",
        ))
        .unwrap();

        assert_eq!(decoded, i128::MIN);
    }
}
