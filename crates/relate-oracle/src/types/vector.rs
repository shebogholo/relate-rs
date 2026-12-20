use relate_common::Error;
use relate_common::wire::Reader;

use super::{
    BindValue, Column, EncodeContext, FromSql, OracleType, ToSql, decode_binary_double,
    decode_binary_float, encode_binary_double, encode_binary_float,
};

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
    Sparse(Box<SparseVector>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SparseVector {
    pub dimensions: u32,
    pub indices: Vec<u32>,
    pub values: Vector,
}

const VERSION_BASE: u8 = 0;
const VERSION_WITH_BINARY: u8 = 1;
const VERSION_WITH_SPARSE: u8 = 2;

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
        let stored = usize::from(reader.u16_be()?);
        let mut indices = Vec::with_capacity(stored.min(reader.remaining() / 4));
        for _ in 0..stored {
            let index = reader.u32_be()?;
            if index >= count {
                return Err(Error::decode(
                    "sparse VECTOR index is outside its dimensions",
                ));
            }
            indices.push(index);
        }
        let values = decode_values(&mut reader, format, stored as u32)?;
        return Ok(Vector::Sparse(Box::new(SparseVector {
            dimensions: count,
            indices,
            values,
        })));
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
            Vector::Binary(_) | Vector::Sparse(_) => Err(format_mismatch(column, "Vec<f64>")),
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

fn format_of(values: &Vector) -> Result<u8, Error> {
    match values {
        Vector::Float32(_) => Ok(FORMAT_FLOAT32),
        Vector::Float64(_) => Ok(FORMAT_FLOAT64),
        Vector::Int8(_) => Ok(FORMAT_INT8),
        Vector::Binary(_) => Ok(FORMAT_BINARY),
        Vector::Sparse(_) => Err(Error::encode("sparse vector values must be dense")),
    }
}

fn dense_len(values: &Vector) -> usize {
    match values {
        Vector::Float32(items) => items.len(),
        Vector::Float64(items) => items.len(),
        Vector::Int8(items) => items.len(),
        Vector::Binary(items) => items.len(),
        Vector::Sparse(sparse) => sparse.indices.len(),
    }
}

fn encode_values(out: &mut Vec<u8>, values: &Vector) {
    match values {
        Vector::Float32(items) => items
            .iter()
            .for_each(|v| out.extend(encode_binary_float(*v))),
        Vector::Float64(items) => items
            .iter()
            .for_each(|v| out.extend(encode_binary_double(*v))),
        Vector::Int8(items) => out.extend(items.iter().map(|v| *v as u8)),
        Vector::Binary(items) => out.extend_from_slice(items),
        Vector::Sparse(_) => {}
    }
}

fn to_u32(len: usize) -> Result<u32, Error> {
    u32::try_from(len).map_err(|_| Error::encode("VECTOR has too many dimensions"))
}

pub(crate) fn encode_vector(value: &Vector) -> Result<Vec<u8>, Error> {
    let mut flags = FLAG_NORM_RESERVED;
    let (version, format, dimensions) = match value {
        Vector::Sparse(sparse) => {
            if sparse.indices.len() != dense_len(&sparse.values) {
                return Err(Error::encode("sparse vector needs one value per index"));
            }
            if sparse
                .indices
                .iter()
                .any(|index| *index >= sparse.dimensions)
            {
                return Err(Error::encode(
                    "sparse vector index is outside its dimensions",
                ));
            }
            flags |= FLAG_SPARSE | FLAG_NORM;
            (
                VERSION_WITH_SPARSE,
                format_of(&sparse.values)?,
                sparse.dimensions,
            )
        }
        Vector::Binary(items) => (
            VERSION_WITH_BINARY,
            FORMAT_BINARY,
            to_u32(items.len())?
                .checked_mul(BITS_PER_BYTE)
                .ok_or_else(|| Error::encode("VECTOR is too large"))?,
        ),
        dense => {
            flags |= FLAG_NORM;
            (VERSION_BASE, format_of(dense)?, to_u32(dense_len(dense))?)
        }
    };
    let mut out = vec![MAGIC_BYTE, version];
    out.extend_from_slice(&flags.to_be_bytes());
    out.push(format);
    out.extend_from_slice(&dimensions.to_be_bytes());
    out.extend_from_slice(&[0; NORM_LEN]);
    if let Vector::Sparse(sparse) = value {
        let count = u16::try_from(sparse.indices.len())
            .map_err(|_| Error::encode("sparse vector has more than 65535 values"))?;
        out.extend_from_slice(&count.to_be_bytes());
        sparse
            .indices
            .iter()
            .for_each(|index| out.extend_from_slice(&index.to_be_bytes()));
        encode_values(&mut out, &sparse.values);
    } else {
        encode_values(&mut out, value);
    }
    Ok(out)
}

fn vector_bind(value: &Vector) -> Result<BindValue, Error> {
    let image = encode_vector(value)?;
    Ok(BindValue::preencoded(
        crate::proto::constants::ORA_TYPE_VECTOR,
        crate::proto::lob::value_based_lob(&image),
    ))
}

impl ToSql for Vector {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        vector_bind(self)
    }
}

impl ToSql for SparseVector {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        vector_bind(&Vector::Sparse(Box::new(self.clone())))
    }
}

impl ToSql for Vec<f32> {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        vector_bind(&Vector::Float32(self.clone()))
    }
}

impl ToSql for Vec<f64> {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        vector_bind(&Vector::Float64(self.clone()))
    }
}

impl ToSql for Vec<i8> {
    fn to_sql(&self, _context: &EncodeContext) -> Result<BindValue, Error> {
        vector_bind(&Vector::Int8(self.clone()))
    }
}

impl FromSql for SparseVector {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match vector_value(column, raw, "SparseVector")? {
            Vector::Sparse(sparse) => Ok(*sparse),
            _ => Err(format_mismatch(column, "SparseVector")),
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
    fn should_roundTripEveryFormat_when_encodedAndDecoded() {
        let values = [
            Vector::Float32(vec![1.5, -2.0]),
            Vector::Float64(vec![0.25, 1e300]),
            Vector::Int8(vec![-128, 0, 127]),
            Vector::Binary(vec![0b1010_0000, 0xff]),
            Vector::Sparse(Box::new(SparseVector {
                dimensions: 10,
                indices: vec![1, 7],
                values: Vector::Float32(vec![3.0, 4.0]),
            })),
        ];

        for value in values {
            assert_eq!(
                decode_vector(&encode_vector(&value).unwrap()).unwrap(),
                value
            );
        }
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
