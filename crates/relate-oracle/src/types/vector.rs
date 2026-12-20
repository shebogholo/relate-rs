use relate_common::wire::Reader;
use relate_common::{Error, ErrorKind};

use super::{Column, FromSql, OracleType, decode_binary_double, decode_binary_float};

const MAGIC_BYTE: u8 = 0xDB;
const MAX_VERSION: u8 = 2;
const FLAG_NORM: u16 = 0x0002;
const FLAG_NORM_RESERVED: u16 = 0x0010;
const FLAG_SPARSE: u16 = 0x0020;
const NORM_LEN: usize = 8;
const FORMAT_FLOAT32: u8 = 2;
const FORMAT_FLOAT64: u8 = 3;
const FORMAT_INT8: u8 = 4;
const FORMAT_BINARY: u8 = 5;
const BITS_PER_BYTE: u32 = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum Vector {
    Float32(Vec<f32>),
    Float64(Vec<f64>),
    Int8(Vec<i8>),
    Binary(Vec<u8>),
}

pub(crate) fn decode_vector(raw: &[u8]) -> Result<Vector, Error> {
    let mut reader = Reader::new(raw);
    if reader.u8()? != MAGIC_BYTE {
        return Err(Error::decode(
            "VECTOR value does not start with the vector magic byte",
        ));
    }
    let version = reader.u8()?;
    if version > MAX_VERSION {
        return Err(Error::decode(format!(
            "VECTOR image version {version} is not supported"
        )));
    }
    let flags = reader.u16_be()?;
    let format = reader.u8()?;
    let count = reader.u32_be()?;
    if flags & (FLAG_NORM | FLAG_NORM_RESERVED) != 0 {
        reader.skip(NORM_LEN)?;
    }
    if flags & FLAG_SPARSE != 0 {
        return Err(Error::new(
            ErrorKind::Unsupported,
            "sparse VECTOR values are not supported; convert them to dense in SQL with to_vector",
        )
        .with_connection_usable(true));
    }
    decode_values(&mut reader, format, count)
}

fn decode_values(reader: &mut Reader<'_>, format: u8, count: u32) -> Result<Vector, Error> {
    let count = count as usize;
    let capacity = count.min(reader.remaining());
    match format {
        FORMAT_FLOAT32 => {
            let mut values = Vec::with_capacity(capacity);
            for _ in 0..count {
                values.push(decode_binary_float(reader.take(4)?)?);
            }
            Ok(Vector::Float32(values))
        }
        FORMAT_FLOAT64 => {
            let mut values = Vec::with_capacity(capacity);
            for _ in 0..count {
                values.push(decode_binary_double(reader.take(8)?)?);
            }
            Ok(Vector::Float64(values))
        }
        FORMAT_INT8 => Ok(Vector::Int8(
            reader.take(count)?.iter().map(|byte| *byte as i8).collect(),
        )),
        FORMAT_BINARY => Ok(Vector::Binary(
            reader.take(count / BITS_PER_BYTE as usize)?.to_vec(),
        )),
        other => Err(Error::decode(format!(
            "VECTOR storage format {other} is not supported"
        ))),
    }
}

fn vector_value(column: &Column, raw: Option<&[u8]>, target: &str) -> Result<Vector, Error> {
    if column.oracle_type != OracleType::Vector {
        return Err(super::mismatch(column, target));
    }
    decode_vector(super::require(column, raw)?)
}

fn format_mismatch(column: &Column, target: &str) -> Error {
    Error::decode(format!(
        "column {} holds a VECTOR in a format that does not convert exactly to {target}",
        column.name
    ))
}

impl FromSql for Vector {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        vector_value(column, raw, "Vector")
    }
}

impl FromSql for Vec<f32> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match vector_value(column, raw, "Vec<f32>")? {
            Vector::Float32(values) => Ok(values),
            _ => Err(format_mismatch(column, "Vec<f32>")),
        }
    }
}

impl FromSql for Vec<f64> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match vector_value(column, raw, "Vec<f64>")? {
            Vector::Float64(values) => Ok(values),
            Vector::Float32(values) => Ok(values.into_iter().map(f64::from).collect()),
            Vector::Int8(values) => Ok(values.into_iter().map(f64::from).collect()),
            Vector::Binary(_) => Err(format_mismatch(column, "Vec<f64>")),
        }
    }
}

impl FromSql for Vec<i8> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match vector_value(column, raw, "Vec<i8>")? {
            Vector::Int8(values) => Ok(values),
            _ => Err(format_mismatch(column, "Vec<i8>")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::encode_binary_float;

    fn image(format: u8, count: u32, values: &[u8]) -> Vec<u8> {
        let mut out = vec![MAGIC_BYTE, 0, 0, 0, format];
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(values);
        out
    }

    #[test]
    fn should_decodeFloats_when_formatIsFloat32() {
        let mut values = Vec::new();
        for value in [1.5f32, -2.0, 0.0] {
            values.extend(encode_binary_float(value));
        }

        let vector = decode_vector(&image(FORMAT_FLOAT32, 3, &values)).unwrap();

        assert_eq!(vector, Vector::Float32(vec![1.5, -2.0, 0.0]));
    }

    #[test]
    fn should_decodeSignedBytes_when_formatIsInt8() {
        let vector = decode_vector(&image(FORMAT_INT8, 3, &[1, 0xff, 0x80])).unwrap();

        assert_eq!(vector, Vector::Int8(vec![1, -1, -128]));
    }

    #[test]
    fn should_refuseImage_when_truncated() {
        assert!(decode_vector(&image(FORMAT_FLOAT64, 4, &[0; 8])).is_err());
        assert!(decode_vector(&[0x00]).is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryImage(raw: Vec<u8>) {
            let _ = decode_vector(&raw);
        }
    }
}
