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
    nodes_left: std::cell::Cell<usize>,
    bytes_left: std::cell::Cell<usize>,
}

impl<'a> Decoder<'a> {
    fn new(
        data: &'a [u8],
        tree_start: usize,
        field_id_length: usize,
        is_relative: bool,
        names: Vec<String>,
    ) -> Self {
        let tree_len = data.len().saturating_sub(tree_start);
        Self {
            data,
            tree_start,
            field_id_length,
            is_relative,
            names,
            nodes_left: std::cell::Cell::new(tree_len.max(1)),
            bytes_left: std::cell::Cell::new(data.len()),
        }
    }

    fn charge_node(&self) -> Result<(), Error> {
        let left = self.nodes_left.get();
        if left == 0 {
            return Err(Error::decode(
                "JSON value references more nodes than it contains; its structure is not a tree",
            ));
        }
        self.nodes_left.set(left - 1);
        Ok(())
    }

    fn charge_bytes(&self, value: &Value) -> Result<(), Error> {
        let size = match value {
            Value::String(text) => text.len(),
            Value::Array(items) => items.len(),
            Value::Object(fields) => fields.keys().map(String::len).sum(),
            _ => 0,
        };
        let left = self.bytes_left.get();
        if size > left {
            return Err(Error::decode(
                "JSON value decodes to more data than it contains",
            ));
        }
        self.bytes_left.set(left - size);
        Ok(())
    }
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
        let decoder = Decoder::new(data, reader.position(), 1, is_relative, Vec::new());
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
    let decoder = Decoder::new(data, reader.position(), field_id_length, is_relative, names);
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
        if position < self.tree_start {
            return Err(corrupt());
        }
        self.charge_node()?;
        let mut reader = self.reader_at(position)?;
        let node_type = reader.u8()?;
        let value = if node_type & NODE_CONTAINER != 0 {
            self.container(&mut reader, node_type, position, depth)?
        } else {
            scalar(&mut reader, node_type)?
        };
        self.charge_bytes(&value)?;
        Ok(value)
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
        Vector::Sparse(_) => {
            return Err(Error::new(
                ErrorKind::Unsupported,
                "sparse VECTOR inside JSON cannot be represented as serde_json::Value",
            )
            .with_connection_usable(true));
        }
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
    let shortest = Number::from_f64(approximate).map(|number| number.to_string());
    if shortest
        .and_then(|text| text.parse::<Decimal>().ok())
        .as_ref()
        == Some(decimal)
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

const FLAG_HASH_ID_UINT8: u16 = 0x0100;
const FLAG_TINY_NODES_STAT: u16 = 0x2000;
const FLAG_INLINE_LEAF: u16 = 0x02;
const FLAG_LEN_IN_PCODE: u16 = 0x04;
const NODE_OBJECT: u8 = 0x84;
const NODE_ARRAY_TYPE: u8 = 0xc0;
const OFFSETS_UINT32: u8 = 0x20;
const MAX_SHORT_FIELD_NAME: usize = 255;
const FNV_OFFSET: u32 = 0x811C_9DC5;
const FNV_PRIME: u32 = 16_777_619;

struct FieldName {
    bytes: Vec<u8>,
    hash: u32,
}

fn field_hash(bytes: &[u8]) -> u32 {
    bytes.iter().fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(FNV_PRIME)
    })
}

fn collect_names(value: &Value, names: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_names(item, names)),
        Value::Object(fields) => {
            for (key, child) in fields {
                names.insert(key.clone());
                collect_names(child, names);
            }
        }
        _ => {}
    }
}

struct Encoder {
    ids: std::collections::HashMap<String, u32>,
    field_id_size: usize,
    tree: Vec<u8>,
}

pub(crate) fn encode_oson(value: &Value) -> Result<Vec<u8>, Error> {
    let mut flags = FLAG_INLINE_LEAF | FLAG_LEN_IN_PCODE;
    let is_scalar = !matches!(value, Value::Array(_) | Value::Object(_));
    let mut names = std::collections::BTreeSet::new();
    collect_names(value, &mut names);
    let mut fields: Vec<FieldName> = names
        .into_iter()
        .map(|name| {
            let bytes = name.into_bytes();
            FieldName {
                hash: field_hash(&bytes),
                bytes,
            }
        })
        .collect();
    if let Some(long) = fields
        .iter()
        .find(|field| field.bytes.len() > MAX_SHORT_FIELD_NAME)
    {
        return Err(Error::encode(format!(
            "JSON field name of {} bytes is longer than the {MAX_SHORT_FIELD_NAME} bytes OSON allows here",
            long.bytes.len()
        )));
    }
    fields.sort_by(|a, b| {
        (a.hash & 0xff, a.bytes.len(), &a.bytes).cmp(&(b.hash & 0xff, b.bytes.len(), &b.bytes))
    });
    let field_id_size = match fields.len() {
        count if count > 65_535 => 4,
        count if count > 255 => 2,
        _ => 1,
    };
    let ids = fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            (
                String::from_utf8_lossy(&field.bytes).into_owned(),
                index as u32 + 1,
            )
        })
        .collect();
    let mut encoder = Encoder {
        ids,
        field_id_size,
        tree: Vec::new(),
    };
    encoder.node(value)?;
    let mut segment = Vec::new();
    let mut offsets = Vec::with_capacity(fields.len());
    for field in &fields {
        offsets.push(segment.len());
        segment.push(field.bytes.len() as u8);
        segment.extend_from_slice(&field.bytes);
    }
    if !is_scalar {
        flags |= FLAG_HASH_ID_UINT8 | FLAG_TINY_NODES_STAT;
        flags |= match field_id_size {
            4 => FLAG_NUM_FNAMES_UINT32,
            2 => FLAG_NUM_FNAMES_UINT16,
            _ => 0,
        };
        if segment.len() > 65_535 {
            flags |= FLAG_FNAMES_SEG_UINT32;
        }
    } else {
        flags |= FLAG_IS_SCALAR;
    }
    if encoder.tree.len() > 65_535 {
        flags |= FLAG_TREE_SEG_UINT32;
    }
    let mut out = MAGIC.to_vec();
    out.push(VERSION_SHORT_NAMES);
    out.extend_from_slice(&flags.to_be_bytes());
    if !is_scalar {
        match field_id_size {
            4 => out.extend_from_slice(&(fields.len() as u32).to_be_bytes()),
            2 => out.extend_from_slice(&(fields.len() as u16).to_be_bytes()),
            _ => out.push(fields.len() as u8),
        }
        push_size(&mut out, segment.len(), flags & FLAG_FNAMES_SEG_UINT32 != 0);
    }
    push_size(
        &mut out,
        encoder.tree.len(),
        flags & FLAG_TREE_SEG_UINT32 != 0,
    );
    if !is_scalar {
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend(fields.iter().map(|field| (field.hash & 0xff) as u8));
        for offset in offsets {
            push_size(&mut out, offset, flags & FLAG_FNAMES_SEG_UINT32 != 0);
        }
        out.extend_from_slice(&segment);
    }
    out.extend_from_slice(&encoder.tree);
    Ok(out)
}

fn push_size(out: &mut Vec<u8>, size: usize, is_wide: bool) {
    if is_wide {
        out.extend_from_slice(&(size as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&(size as u16).to_be_bytes());
    }
}

impl Encoder {
    fn node(&mut self, value: &Value) -> Result<(), Error> {
        match value {
            Value::Null => self.tree.push(TYPE_NULL),
            Value::Bool(true) => self.tree.push(TYPE_TRUE),
            Value::Bool(false) => self.tree.push(TYPE_FALSE),
            Value::Number(number) => self.number(number)?,
            Value::String(text) => self.string(text),
            Value::Array(items) => {
                self.container_header(NODE_ARRAY_TYPE, items.len());
                let slots = self.reserve_offsets(items.len());
                for (index, item) in items.iter().enumerate() {
                    self.patch_offset(slots + index * 4);
                    self.node(item)?;
                }
            }
            Value::Object(fields) => {
                self.container_header(NODE_OBJECT, fields.len());
                for key in fields.keys() {
                    let id = self.ids.get(key).copied().unwrap_or_default();
                    let bytes = id.to_be_bytes();
                    self.tree
                        .extend_from_slice(bytes.get(4 - self.field_id_size..).unwrap_or_default());
                }
                let slots = self.reserve_offsets(fields.len());
                for (index, child) in fields.values().enumerate() {
                    self.patch_offset(slots + index * 4);
                    self.node(child)?;
                }
            }
        }
        Ok(())
    }

    fn container_header(&mut self, node_type: u8, count: usize) {
        let mut node_type = node_type | OFFSETS_UINT32;
        if count > 65_535 {
            node_type |= CHILDREN_UINT32;
        } else if count > 255 {
            node_type |= CHILDREN_UINT16;
        }
        self.tree.push(node_type);
        if count < 256 {
            self.tree.push(count as u8);
        } else if count < 65_536 {
            self.tree.extend_from_slice(&(count as u16).to_be_bytes());
        } else {
            self.tree.extend_from_slice(&(count as u32).to_be_bytes());
        }
    }

    fn reserve_offsets(&mut self, count: usize) -> usize {
        let start = self.tree.len();
        self.tree.resize(start + count * 4, 0);
        start
    }

    fn patch_offset(&mut self, slot: usize) {
        let offset = (self.tree.len() as u32).to_be_bytes();
        if let Some(target) = self.tree.get_mut(slot..slot + 4) {
            target.copy_from_slice(&offset);
        }
    }

    fn number(&mut self, number: &Number) -> Result<(), Error> {
        let decimal: Decimal = number.to_string().parse().map_err(|_| {
            Error::encode(format!(
                "JSON number {number} cannot be stored as an Oracle NUMBER"
            ))
        })?;
        let bytes = super::encode_number(&decimal)?;
        self.tree.push(TYPE_NUMBER_UINT8);
        self.tree.push(bytes.len() as u8);
        self.tree.extend_from_slice(&bytes);
        Ok(())
    }

    fn string(&mut self, text: &str) {
        let bytes = text.as_bytes();
        if bytes.len() < 256 {
            self.tree.push(TYPE_STRING_UINT8);
            self.tree.push(bytes.len() as u8);
        } else if bytes.len() < 65_536 {
            self.tree.push(TYPE_STRING_UINT16);
            self.tree
                .extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        } else {
            self.tree.push(TYPE_STRING_UINT32);
            self.tree
                .extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        }
        self.tree.extend_from_slice(bytes);
    }
}

impl super::ToSql for Value {
    fn to_sql(&self, _context: &super::EncodeContext) -> Result<super::BindValue, Error> {
        let image = encode_oson(self)?;
        Ok(super::BindValue::preencoded(
            crate::proto::constants::ORA_TYPE_JSON,
            crate::proto::lob::value_based_lob(&image),
        ))
    }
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

    fn shared_dag(depth: usize) -> Vec<u8> {
        let mut data = MAGIC.to_vec();
        data.push(VERSION_SHORT_NAMES);
        data.extend_from_slice(&FLAG_IS_SCALAR.to_be_bytes());
        data.extend_from_slice(&[0, 0]);
        let tree_start = data.len();
        for level in 0..depth {
            let next = ((level + 1) * 6) as u16;
            data.extend_from_slice(&[NODE_CONTAINER | NODE_ARRAY, 2]);
            data.extend_from_slice(&next.to_be_bytes());
            data.extend_from_slice(&next.to_be_bytes());
        }
        let _ = tree_start;
        data.push(TYPE_NULL);
        data
    }

    #[test]
    fn should_refuseQuickly_when_nodesAreSharedExponentially() {
        let data = shared_dag(40);
        let started = std::time::Instant::now();

        let result = decode_oson(&data);

        assert!(result.is_err());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn should_decodeSmallTree_when_childrenAreDistinct() {
        let data = shared_dag(1);

        let result = decode_oson(&data).unwrap();

        assert_eq!(result, serde_json::json!([null, null]));
    }

    fn json_value() -> impl proptest::strategy::Strategy<Value = Value> {
        use proptest::prelude::*;
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::from),
            (-1.0e15f64..1.0e15).prop_map(Value::from),
            ".{0,40}".prop_map(Value::String),
        ];
        leaf.prop_recursive(4, 64, 8, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
                proptest::collection::btree_map("[a-z\\u{1F980}]{1,12}", inner, 0..8)
                    .prop_map(|map| Value::Object(map.into_iter().collect())),
            ]
        })
    }

    #[test]
    fn should_roundTripNestedValue_when_encodedAndDecoded() {
        let value = serde_json::json!({
            "name": "Rex 🦀",
            "big": 12345678901234567890u64,
            "neg": -42,
            "pi": 3.25,
            "list": [1, [2, {"deep": null}], "x"],
            "empty": {},
            "flag": true
        });

        let decoded = decode_oson(&encode_oson(&value).unwrap()).unwrap();

        assert_eq!(decoded, value);
    }

    fn same_json(left: &Value, right: &Value) -> bool {
        match (left, right) {
            (Value::Number(a), Value::Number(b)) => {
                a.to_string().parse::<Decimal>().ok() == b.to_string().parse::<Decimal>().ok()
            }
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_json(x, y))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(key, x)| b.get(key).is_some_and(|y| same_json(x, y)))
            }
            _ => left == right,
        }
    }

    proptest::proptest! {
        #[test]
        fn should_roundTrip_when_anyJsonValueIsEncoded(value in json_value()) {
            let decoded = decode_oson(&encode_oson(&value).unwrap()).unwrap();
            proptest::prop_assert!(same_json(&decoded, &value), "{decoded} != {value}");
        }

        #[test]
        fn should_neverPanic_when_decodingArbitraryOson(raw: Vec<u8>) {
            let mut data = MAGIC.to_vec();
            data.extend(raw);
            let _ = decode_oson(&data);
        }
    }
}
