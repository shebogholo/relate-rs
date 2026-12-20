use relate_common::wire::Reader;
use relate_common::{Decimal, Error, ErrorKind};
use serde_json::{Map, Number, Value};

use super::{
    Column, FromSql, OracleType, Vector, decode_binary_double, decode_binary_float, decode_number,
    decode_timestamp, decode_vector,
};

const MAGIC: [u8; 3] = [0xff, 0x4a, 0x5a];
const VERSION_SHORT_NAMES: u8 = 1;
const VERSION_LONG_NAMES: u8 = 3;
const FLAG_NUM_FNAMES_UINT16: u16 = 0x0400;
const FLAG_FNAMES_SEG_UINT32: u16 = 0x0800;
const FLAG_TREE_SEG_UINT32: u16 = 0x1000;
const FLAG_REL_OFFSET_MODE: u16 = 0x01;
const FLAG_NUM_FNAMES_UINT32: u16 = 0x08;
const FLAG_IS_SCALAR: u16 = 0x10;
const FLAG_SEC_FNAMES_SEG_UINT16: u16 = 0x0100;
const NODE_CONTAINER: u8 = 0x80;
const NODE_ARRAY: u8 = 0x40;
const NODE_OFFSET_UINT32: u8 = 0x20;
const CHILDREN_MASK: u8 = 0x18;
const CHILDREN_UINT16: u8 = 0x08;
const CHILDREN_UINT32: u8 = 0x10;
const CHILDREN_SHARED: u8 = 0x18;
const TYPE_NULL: u8 = 0x30;
const TYPE_TRUE: u8 = 0x31;
const TYPE_FALSE: u8 = 0x32;
const TYPE_STRING_UINT8: u8 = 0x33;
const TYPE_NUMBER_UINT8: u8 = 0x34;
const TYPE_BINARY_DOUBLE: u8 = 0x36;
const TYPE_STRING_UINT16: u8 = 0x37;
const TYPE_STRING_UINT32: u8 = 0x38;
const TYPE_TIMESTAMP: u8 = 0x39;
const TYPE_DATE: u8 = 0x3c;
const TYPE_TIMESTAMP_TZ: u8 = 0x7c;
const TYPE_TIMESTAMP7: u8 = 0x7d;
const TYPE_BINARY_FLOAT: u8 = 0x7f;
const TYPE_EXTENDED: u8 = 0x7b;
const TYPE_VECTOR: u8 = 0x01;
const MAX_DEPTH: usize = 1000;

struct Decoder<'a> {
    data: &'a [u8],
    tree_start: usize,
    field_id_length: usize,
    is_relative: bool,
    names: Vec<String>,
}

pub(crate) fn decode_oson(data: &[u8]) -> Result<Value, Error> {
    let mut reader = Reader::new(data);
    if reader.take(3)? != MAGIC {
        return Err(Error::decode(
            "JSON value does not start with the OSON magic bytes",
        ));
    }
    let version = reader.u8()?;
    if version != VERSION_SHORT_NAMES && version != VERSION_LONG_NAMES {
        return Err(Error::decode(format!(
            "OSON version {version} is not supported"
        )));
    }
    let flags = reader.u16_be()?;
    let is_relative = flags & FLAG_REL_OFFSET_MODE != 0;
    if flags & FLAG_IS_SCALAR != 0 {
        reader.skip(if flags & FLAG_TREE_SEG_UINT32 != 0 {
            4
        } else {
            2
        })?;
        let decoder = Decoder {
            data,
            tree_start: reader.position(),
            field_id_length: 1,
            is_relative,
            names: Vec::new(),
        };
        return decoder.node(reader.position(), 0);
    }
    let (short_count, field_id_length) = if flags & FLAG_NUM_FNAMES_UINT32 != 0 {
        (reader.u32_be()? as usize, 4)
    } else if flags & FLAG_NUM_FNAMES_UINT16 != 0 {
        (usize::from(reader.u16_be()?), 2)
    } else {
        (usize::from(reader.u8()?), 1)
    };
    let (short_offset_size, short_seg_size) = if flags & FLAG_FNAMES_SEG_UINT32 != 0 {
        (4, reader.u32_be()? as usize)
    } else {
        (2, usize::from(reader.u16_be()?))
    };
    let mut long = (0usize, 0usize, 0usize);
    if version == VERSION_LONG_NAMES {
        let secondary = reader.u16_be()?;
        let offset_size = if secondary & FLAG_SEC_FNAMES_SEG_UINT16 != 0 {
            2
        } else {
            4
        };
        long = (
            reader.u32_be()? as usize,
            offset_size,
            reader.u32_be()? as usize,
        );
    }
    if flags & FLAG_TREE_SEG_UINT32 != 0 {
        reader.skip(4)?;
    } else {
        reader.skip(2)?;
    }
    let _tiny_nodes = reader.u16_be()?;
    let mut names = read_names(
        &mut reader,
        short_count,
        short_offset_size,
        short_seg_size,
        false,
    )?;
    names.extend(read_names(&mut reader, long.0, long.1, long.2, true)?);
    let decoder = Decoder {
        data,
        tree_start: reader.position(),
        field_id_length,
        is_relative,
        names,
    };
    decoder.node(decoder.tree_start, 0)
}

fn read_names(
    reader: &mut Reader<'_>,
    count: usize,
    offset_size: usize,
    segment_size: usize,
    is_long: bool,
) -> Result<Vec<String>, Error> {
    if count == 0 {
        return Ok(Vec::new());
    }
    reader.skip(
        count
            .checked_mul(if is_long { 2 } else { 1 })
            .ok_or_else(too_large)?,
    )?;
    let offsets = reader.take(count.checked_mul(offset_size).ok_or_else(too_large)?)?;
    let segment = reader.take(segment_size)?;
    let mut offsets = Reader::new(offsets);
    let mut names = Vec::with_capacity(count.min(segment.len() + 1));
    for _ in 0..count {
        let offset = if offset_size == 2 {
            usize::from(offsets.u16_be()?)
        } else {
            offsets.u32_be()? as usize
        };
        let mut name = Reader::new(segment.get(offset..).ok_or_else(corrupt)?);
        let len = if is_long {
            usize::from(name.u16_be()?)
        } else {
            usize::from(name.u8()?)
        };
        names.push(utf8(name.take(len)?)?);
    }
    Ok(names)
}

impl Decoder<'_> {
    fn reader_at(&self, position: usize) -> Result<Reader<'_>, Error> {
        let mut reader = Reader::new(self.data);
        reader.skip(position)?;
        Ok(reader)
    }

    fn node(&self, position: usize, depth: usize) -> Result<Value, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::decode("JSON value is nested too deeply"));
        }
        let mut reader = self.reader_at(position)?;
        let node_type = reader.u8()?;
        if node_type & NODE_CONTAINER != 0 {
            return self.container(&mut reader, node_type, position, depth);
        }
        scalar(&mut reader, node_type)
    }

    fn container(
        &self,
        reader: &mut Reader<'_>,
        node_type: u8,
        position: usize,
        depth: usize,
    ) -> Result<Value, Error> {
        let is_object = node_type & NODE_ARRAY == 0;
        let container_offset = position.checked_sub(self.tree_start).ok_or_else(corrupt)?;
        let (mut count, is_shared) = children(reader, node_type)?;
        let mut field_ids = reader.clone();
        let mut offsets = reader.clone();
        if is_shared {
            let shared = self.offset(reader, node_type)?;
            offsets = reader.clone();
            let mut header =
                self.reader_at(self.tree_start.checked_add(shared).ok_or_else(corrupt)?)?;
            let shared_type = header.u8()?;
            count = children(&mut header, shared_type)?.0;
            field_ids = header;
        } else if is_object {
            offsets.skip(
                self.field_id_length
                    .checked_mul(count)
                    .ok_or_else(too_large)?,
            )?;
        }
        let mut object = Map::new();
        let mut array = Vec::with_capacity(count.min(self.data.len()));
        for _ in 0..count {
            let mut offset = self.offset(&mut offsets, node_type)?;
            if self.is_relative {
                offset = offset.checked_add(container_offset).ok_or_else(corrupt)?;
            }
            let child = self.node(
                self.tree_start.checked_add(offset).ok_or_else(corrupt)?,
                depth + 1,
            )?;
            if is_object {
                object.insert(self.field_name(&mut field_ids)?, child);
            } else {
                array.push(child);
            }
        }
        Ok(if is_object {
            Value::Object(object)
        } else {
            Value::Array(array)
        })
    }

    fn offset(&self, reader: &mut Reader<'_>, node_type: u8) -> Result<usize, Error> {
        if node_type & NODE_OFFSET_UINT32 != 0 {
            Ok(reader.u32_be()? as usize)
        } else {
            Ok(usize::from(reader.u16_be()?))
        }
    }

    fn field_name(&self, reader: &mut Reader<'_>) -> Result<String, Error> {
        let id = match self.field_id_length {
            1 => usize::from(reader.u8()?),
            2 => usize::from(reader.u16_be()?),
            _ => reader.u32_be()? as usize,
        };
        id.checked_sub(1)
            .and_then(|index| self.names.get(index))
            .cloned()
            .ok_or_else(corrupt)
    }
}

fn children(reader: &mut Reader<'_>, node_type: u8) -> Result<(usize, bool), Error> {
    match node_type & CHILDREN_MASK {
        0 => Ok((usize::from(reader.u8()?), false)),
        CHILDREN_UINT16 => Ok((usize::from(reader.u16_be()?), false)),
        CHILDREN_UINT32 => Ok((reader.u32_be()? as usize, false)),
        CHILDREN_SHARED => Ok((0, true)),
        _ => Err(corrupt()),
    }
}

fn scalar(reader: &mut Reader<'_>, node_type: u8) -> Result<Value, Error> {
    match node_type {
        TYPE_NULL => Ok(Value::Null),
        TYPE_TRUE => Ok(Value::Bool(true)),
        TYPE_FALSE => Ok(Value::Bool(false)),
        TYPE_DATE | TYPE_TIMESTAMP7 => timestamp(reader.take(7)?),
        TYPE_TIMESTAMP => timestamp(reader.take(11)?),
        TYPE_TIMESTAMP_TZ => timestamp(reader.take(13)?),
        TYPE_BINARY_FLOAT => float(f64::from(decode_binary_float(reader.take(4)?)?)),
        TYPE_BINARY_DOUBLE => float(decode_binary_double(reader.take(8)?)?),
        TYPE_STRING_UINT8 => {
            let len = usize::from(reader.u8()?);
            Ok(Value::String(utf8(reader.take(len)?)?))
        }
        TYPE_STRING_UINT16 => {
            let len = usize::from(reader.u16_be()?);
            Ok(Value::String(utf8(reader.take(len)?)?))
        }
        TYPE_STRING_UINT32 => {
            let len = reader.u32_be()? as usize;
            Ok(Value::String(utf8(reader.take(len)?)?))
        }
        TYPE_NUMBER_UINT8 => {
            let len = usize::from(reader.u8()?);
            number(reader.take(len)?)
        }
        TYPE_EXTENDED => extended(reader),
        other if matches!(other & 0xf0, 0x20 | 0x60) => number(reader.take(usize::from(other & 0x0f) + 1)?),
        other if matches!(other & 0xf0, 0x40 | 0x50) => number(reader.take(usize::from(other & 0x0f))?),
        0 => Ok(Value::String(String::new())),
        other if other & 0xe0 == 0 => Ok(Value::String(utf8(reader.take(usize::from(other))?)?)),
        other => Err(Error::new(
            ErrorKind::Unsupported,
            format!("JSON node type {other:#04x} (binary, interval or id) cannot be represented as serde_json::Value"),
        )
        .with_connection_usable(true)),
    }
}

fn extended(reader: &mut Reader<'_>) -> Result<Value, Error> {
    if reader.u8()? != TYPE_VECTOR {
        return Err(
            Error::new(ErrorKind::Unsupported, "unknown extended JSON node type")
                .with_connection_usable(true),
        );
    }
    let len = reader.u32_be()? as usize;
    let values: Vec<Value> = match decode_vector(reader.take(len)?)? {
        Vector::Float32(values) => values
            .into_iter()
            .map(|v| float(f64::from(v)))
            .collect::<Result<_, _>>()?,
        Vector::Float64(values) => values.into_iter().map(float).collect::<Result<_, _>>()?,
        Vector::Int8(values) => values
            .into_iter()
            .map(|v| Value::from(i64::from(v)))
            .collect(),
        Vector::Binary(values) => values
            .into_iter()
            .map(|v| Value::from(u64::from(v)))
            .collect(),
    };
    Ok(Value::Array(values))
}

fn number(raw: &[u8]) -> Result<Value, Error> {
    let decimal = decode_number(raw)?;
    exact_number(&decimal)
}

fn exact_number(decimal: &Decimal) -> Result<Value, Error> {
    if let Ok(integer) = i64::try_from(decimal) {
        return Ok(Value::from(integer));
    }
    if let Ok(integer) = u64::try_from(decimal) {
        return Ok(Value::from(integer));
    }
    let text = decimal.to_string();
    let approximate: f64 = text.parse().map_err(|_| corrupt())?;
    if approximate.is_finite()
        && approximate.to_string().parse::<Decimal>().ok().as_ref() == Some(decimal)
    {
        return float(approximate);
    }
    Err(Error::decode(format!(
        "JSON number {text} cannot be represented exactly by serde_json::Value; read the column as text with json_serialize"
    )))
}

fn float(value: f64) -> Result<Value, Error> {
    Number::from_f64(value).map(Value::Number).ok_or_else(|| {
        Error::decode("JSON value holds NaN or infinity, which serde_json cannot represent")
    })
}

fn timestamp(raw: &[u8]) -> Result<Value, Error> {
    Ok(Value::String(decode_timestamp(raw)?.to_iso_string()))
}

fn utf8(raw: &[u8]) -> Result<String, Error> {
    String::from_utf8(raw.to_vec()).map_err(|_| Error::decode("JSON text is not valid UTF-8"))
}

fn corrupt() -> Error {
    Error::decode("JSON value has an invalid OSON structure")
}

fn too_large() -> Error {
    Error::decode("JSON value declares more data than it holds")
}

impl FromSql for Value {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        if column.oracle_type != OracleType::Json {
            return Err(super::mismatch(column, "serde_json::Value"));
        }
        decode_oson(super::require(column, raw)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryOson(raw: Vec<u8>) {
            let mut data = MAGIC.to_vec();
            data.extend(raw);
            let _ = decode_oson(&data);
        }
    }
}
