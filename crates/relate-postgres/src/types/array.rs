use bytes::{BufMut, BytesMut};
use relate_common::Error;
use relate_common::wire::{Reader, patch};

use super::{Encoded, Format, FromSql, SqlValue, ToSql, Type, encode_mismatch};

const NULL_LENGTH: i32 = -1;
const LOWER_BOUND: i32 = 1;
const ONE_DIMENSION: i32 = 1;
const NO_DIMENSIONS: i32 = 0;

impl<'a, T: FromSql<'a>> FromSql<'a> for Vec<T> {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let raw = value.non_null("Vec<T>")?;
        let element_type = value
            .ty()
            .element()
            .filter(|_| value.format() == Format::Binary)
            .ok_or_else(|| value.mismatch("Vec<T>"))?;
        let mut reader = Reader::new(raw);
        let dimensions = reader.i32_be()?;
        let _has_nulls = reader.i32_be()?;
        let declared_element = Type::from_oid(reader.u32_be()?);
        if declared_element != element_type {
            return Err(value.invalid("array element type does not match the column type"));
        }
        let count = match dimensions {
            NO_DIMENSIONS => 0,
            ONE_DIMENSION => {
                let len = reader.i32_be()?;
                let _lower_bound = reader.i32_be()?;
                usize::try_from(len).map_err(|_| value.invalid("negative array length"))?
            }
            _ => return Err(value.invalid("only one-dimensional arrays decode into Vec<T>")),
        };
        if count > reader.remaining() / 4 {
            return Err(value.invalid("array length exceeds the bytes received"));
        }
        let mut elements = Vec::with_capacity(count);
        for _ in 0..count {
            let len = reader.i32_be()?;
            let element = if len == NULL_LENGTH {
                None
            } else {
                let len =
                    usize::try_from(len).map_err(|_| value.invalid("negative element length"))?;
                Some(reader.take(len)?)
            };
            elements.push(T::from_sql(SqlValue::new(
                element_type,
                Format::Binary,
                element,
                value.column(),
            ))?);
        }
        if !reader.is_empty() {
            return Err(value.invalid("array has trailing bytes"));
        }
        Ok(elements)
    }
}

fn encode_array<T: ToSql>(items: &[T], ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
    let element_type = ty.element().ok_or_else(|| encode_mismatch("slice", ty))?;
    let count = i32::try_from(items.len())
        .map_err(|_| Error::encode("array has more than 2^31 elements"))?;
    out.put_i32(ONE_DIMENSION);
    let nulls_at = out.len();
    out.put_i32(0);
    out.put_u32(element_type.oid());
    out.put_i32(count);
    out.put_i32(LOWER_BOUND);
    let mut has_nulls = false;
    for item in items {
        let length_at = out.len();
        out.put_i32(0);
        match item.to_sql(element_type, out)? {
            Encoded::Null => {
                has_nulls = true;
                out.truncate(length_at + 4);
                patch(out, length_at, &NULL_LENGTH.to_be_bytes())?;
            }
            Encoded::Value(Format::Binary) => {
                let len = i32::try_from(out.len() - length_at - 4)
                    .map_err(|_| Error::encode("array element is larger than 1 GiB"))?;
                patch(out, length_at, &len.to_be_bytes())?;
            }
            Encoded::Value(Format::Text) => {
                return Err(Error::encode(format!(
                    "array elements of type {element_type} need a binary encoding"
                )));
            }
        }
    }
    patch(out, nulls_at, &i32::from(has_nulls).to_be_bytes())?;
    Ok(Encoded::Value(Format::Binary))
}

impl<T: ToSql> ToSql for [T] {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        encode_array(self, ty, out)
    }
}

impl<T: ToSql> ToSql for Vec<T> {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        encode_array(self, ty, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_roundTripWithNulls_when_arrayOfOptions() {
        let items = vec![Some(1i32), None, Some(3)];
        let mut out = BytesMut::new();

        items.to_sql(Type::INT4_ARRAY, &mut out).unwrap();
        let decoded: Vec<Option<i32>> = Vec::from_sql(SqlValue::new(
            Type::INT4_ARRAY,
            Format::Binary,
            Some(&out),
            "a",
        ))
        .unwrap();

        assert_eq!(decoded, items);
    }

    #[test]
    fn should_failDecode_when_elementIsNullButTypeIsNotOption() {
        let items = vec![Some(1i32), None];
        let mut out = BytesMut::new();
        items.to_sql(Type::INT4_ARRAY, &mut out).unwrap();

        let decoded = Vec::<i32>::from_sql(SqlValue::new(
            Type::INT4_ARRAY,
            Format::Binary,
            Some(&out),
            "a",
        ));

        assert!(decoded.is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryArray(raw: Vec<u8>) {
            let _ = Vec::<Option<i64>>::from_sql(SqlValue::new(Type::INT8_ARRAY, Format::Binary, Some(&raw), "a"));
            let _ = Vec::<Option<String>>::from_sql(SqlValue::new(Type::TEXT_ARRAY, Format::Binary, Some(&raw), "a"));
        }
    }
}
