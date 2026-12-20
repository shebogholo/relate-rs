use bytes::{BufMut, Bytes, BytesMut};
use relate_common::Error;
use relate_common::wire::Reader as WireReader;

use super::buffer::{Decoded, Reader};
use super::capabilities::Capabilities;
use super::describe::{ColumnInfo, parse_describe_info};

const FLAG_NULLABLE: u8 = 1;
const FLAG_JSON: u8 = 1 << 1;
const FLAG_OSON: u8 = 1 << 2;
const MAX_ENCODED_COLUMNS: u16 = u16::MAX;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorHandle {
    pub cursor_id: u16,
    pub columns: Vec<ColumnInfo>,
    pub stamp: CursorStamp,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorStamp {
    pub owner: u64,
    pub generation: u64,
    pub token: u64,
}

pub fn parse_cursor_value(reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<Option<Bytes>> {
    let _length = reader.u8()?;
    let columns = parse_describe_info(reader, caps)?;
    let cursor_id = reader.ub2()?;
    if cursor_id == 0 {
        return Ok(None);
    }
    Ok(Some(encode_handle(&CursorHandle {
        cursor_id,
        columns,
        stamp: CursorStamp::default(),
    })))
}

pub fn skip_object_value(reader: &mut Reader<'_>) -> Decoded<Option<Bytes>> {
    reader.skip_bytes_with_length()?;
    reader.skip_bytes_with_length()?;
    reader.skip_bytes_with_length()?;
    let _version = reader.ub2()?;
    let len = reader.ub4()?;
    let _flags = reader.ub2()?;
    if len == 0 {
        return Ok(None);
    }
    Ok(reader.bytes()?.map(Bytes::from))
}

pub fn encode_handle(handle: &CursorHandle) -> Bytes {
    let mut out = BytesMut::new();
    out.put_u64(handle.stamp.owner);
    out.put_u64(handle.stamp.generation);
    out.put_u64(handle.stamp.token);
    out.put_u16(handle.cursor_id);
    let count = u16::try_from(handle.columns.len()).unwrap_or(MAX_ENCODED_COLUMNS);
    out.put_u16(count);
    for column in handle.columns.iter().take(usize::from(count)) {
        encode_column(&mut out, column);
    }
    out.freeze()
}

fn encode_column(out: &mut BytesMut, column: &ColumnInfo) {
    out.put_u8(column.ora_type);
    out.put_u8(column.csfrm);
    out.put_i8(column.precision);
    out.put_i8(column.scale);
    out.put_u32(column.buffer_size);
    out.put_u32(column.max_size);
    let mut flags = 0;
    if column.is_nullable {
        flags |= FLAG_NULLABLE;
    }
    if column.is_json {
        flags |= FLAG_JSON;
    }
    if column.is_oson {
        flags |= FLAG_OSON;
    }
    out.put_u8(flags);
    out.put_u8(column.fetch_ora_type);
    put_text(out, &column.name);
    put_text(out, column.type_name.as_deref().unwrap_or_default());
}

fn put_text(out: &mut BytesMut, text: &str) {
    let bytes = text.as_bytes();
    let len = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
    out.put_u16(len);
    out.put_slice(bytes.get(..usize::from(len)).unwrap_or_default());
}

fn read_text(reader: &mut WireReader<'_>) -> Result<String, Error> {
    let len = reader.u16_be()?;
    std::str::from_utf8(reader.take(usize::from(len))?)
        .map(str::to_owned)
        .map_err(|_| Error::decode("cursor column text is not valid UTF-8"))
}

pub fn decode_handle(raw: &[u8]) -> Result<CursorHandle, Error> {
    let mut reader = WireReader::new(raw);
    let stamp = CursorStamp {
        owner: reader.u64_be()?,
        generation: reader.u64_be()?,
        token: reader.u64_be()?,
    };
    let cursor_id = reader.u16_be()?;
    let count = reader.u16_be()?;
    let mut columns = Vec::with_capacity(usize::from(count).min(reader.remaining()));
    for _ in 0..count {
        columns.push(decode_column(&mut reader)?);
    }
    Ok(CursorHandle {
        cursor_id,
        columns,
        stamp,
    })
}

fn decode_column(reader: &mut WireReader<'_>) -> Result<ColumnInfo, Error> {
    let ora_type = reader.u8()?;
    let csfrm = reader.u8()?;
    let precision = reader.u8()? as i8;
    let scale = reader.u8()? as i8;
    let buffer_size = reader.u32_be()?;
    let max_size = reader.u32_be()?;
    let flags = reader.u8()?;
    let fetch_ora_type = reader.u8()?;
    let name = read_text(reader)?;
    let type_name = Some(read_text(reader)?).filter(|text| !text.is_empty());
    Ok(ColumnInfo {
        name,
        ora_type,
        csfrm,
        precision,
        scale,
        buffer_size,
        max_size,
        is_nullable: flags & FLAG_NULLABLE != 0,
        is_json: flags & FLAG_JSON != 0,
        is_oson: flags & FLAG_OSON != 0,
        fetch_ora_type,
        type_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::constants::*;

    fn column(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.to_owned(),
            ora_type: ORA_TYPE_NUMBER,
            csfrm: 0,
            precision: 10,
            scale: -2,
            buffer_size: 22,
            max_size: 22,
            is_nullable: true,
            is_json: false,
            is_oson: true,
            fetch_ora_type: ORA_TYPE_NUMBER,
            type_name: Some("APP.POINT".to_owned()),
        }
    }

    #[test]
    fn should_roundTripHandle_when_encodedAndDecoded() {
        let handle = CursorHandle {
            cursor_id: 77,
            columns: vec![column("ID"), column("NAME_é")],
            stamp: CursorStamp {
                owner: 1,
                generation: 2,
                token: 3,
            },
        };

        let decoded = decode_handle(&encode_handle(&handle)).unwrap();

        assert_eq!(decoded, handle);
    }

    #[test]
    fn should_skipWholeObject_when_valueHasPackedData() {
        let data = [
            1, 2, 2, 0xAA, 0xBB, 0, 0, 1, 1, 1, 3, 1, 1, 3, 1, 2, 3, 0x55,
        ];
        let mut reader = Reader::new(&data);

        let value = skip_object_value(&mut reader).unwrap();

        assert_eq!(value.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(reader.u8().unwrap(), 0x55);
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryHandle(raw: Vec<u8>) {
            let _ = decode_handle(&raw);
        }

        #[test]
        fn should_neverPanic_when_skippingArbitraryObject(raw: Vec<u8>) {
            let _ = skip_object_value(&mut Reader::new(&raw));
        }
    }
}
