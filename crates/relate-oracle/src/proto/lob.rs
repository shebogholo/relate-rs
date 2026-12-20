use bytes::{BufMut, Bytes, BytesMut};
use relate_common::Error;
use relate_common::wire::Reader as WireReader;

use super::buffer::{Decoded, Reader, Writer, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use super::messages::{Sequence, close_cursors_piggyback, function_header};
use super::response::{Handled, Handler};

const ARRAY_LOB_FIELDS: usize = 3;
const MAX_LOCATOR_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatorValue {
    pub size: u64,
    pub chunk_size: u32,
    pub locator: Vec<u8>,
}

pub fn parse_locator_value(reader: &mut Reader<'_>, ora_type: u8) -> Decoded<Option<Bytes>> {
    if reader.ub4()? == 0 {
        return Ok(None);
    }
    let (size, chunk_size) = if ora_type == ORA_TYPE_BFILE {
        (0, 0)
    } else {
        (reader.ub8()?, reader.ub4()?)
    };
    let Some(locator) = reader.bytes()? else {
        return Ok(None);
    };
    if locator.len() > MAX_LOCATOR_LEN {
        return invalid(format!(
            "LOB locator of {} bytes is too large",
            locator.len()
        ));
    }
    Ok(Some(encode_locator(&LocatorValue {
        size,
        chunk_size,
        locator,
    })))
}

pub fn encode_locator(value: &LocatorValue) -> Bytes {
    let mut out = BytesMut::with_capacity(12 + value.locator.len());
    out.put_u64(value.size);
    out.put_u32(value.chunk_size);
    out.put_slice(&value.locator);
    out.freeze()
}

pub fn decode_locator(raw: &[u8]) -> Result<LocatorValue, Error> {
    let mut reader = WireReader::new(raw);
    let size = reader.u64_be()?;
    let chunk_size = reader.u32_be()?;
    let locator = reader.rest().to_vec();
    if locator.is_empty() || locator.len() > MAX_LOCATOR_LEN {
        return Err(Error::decode("LOB locator is empty or too large"));
    }
    Ok(LocatorValue {
        size,
        chunk_size,
        locator,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobOperation {
    Length,
    ChunkSize,
    Read { offset: u64, amount: u64 },
    Write { offset: u64 },
    Trim { new_size: u64 },
    FreeTemporary,
    FileExists,
    FileOpen,
    FileClose,
    FileIsOpen,
}

impl LobOperation {
    fn code(self) -> u32 {
        match self {
            Self::Length => LOB_OP_GET_LENGTH,
            Self::ChunkSize => LOB_OP_GET_CHUNK_SIZE,
            Self::Read { .. } => LOB_OP_READ,
            Self::Write { .. } => LOB_OP_WRITE,
            Self::Trim { .. } => LOB_OP_TRIM,
            Self::FreeTemporary => LOB_OP_FREE_TEMP,
            Self::FileExists => LOB_OP_FILE_EXISTS,
            Self::FileOpen => LOB_OP_FILE_OPEN,
            Self::FileClose => LOB_OP_FILE_CLOSE,
            Self::FileIsOpen => LOB_OP_FILE_IS_OPEN,
        }
    }

    fn returns_flag(self) -> bool {
        matches!(self, Self::FileExists | Self::FileIsOpen)
    }

    fn source_offset(self) -> u64 {
        match self {
            Self::Read { offset, .. } | Self::Write { offset } => offset,
            _ => 0,
        }
    }

    fn amount(self) -> Option<u64> {
        match self {
            Self::Length | Self::ChunkSize => Some(0),
            Self::Read { amount, .. } => Some(amount),
            Self::Trim { new_size } => Some(new_size),
            Self::FileOpen => Some(LOB_OPEN_READ_ONLY),
            Self::Write { .. }
            | Self::FreeTemporary
            | Self::FileExists
            | Self::FileClose
            | Self::FileIsOpen => None,
        }
    }
}

pub fn lob_request(
    caps: &Capabilities,
    sequence: &mut Sequence,
    operation: LobOperation,
    locator: &[u8],
    data: Option<&[u8]>,
    cursors_to_close: &[u32],
) -> Writer {
    let mut writer = Writer::new();
    close_cursors_piggyback(&mut writer, caps, sequence, cursors_to_close);
    function_header(&mut writer, caps, sequence, FUNC_LOB_OP);
    writer.u8(1);
    writer.ub4(locator.len() as u32);
    writer.u8(0);
    writer.ub4(0);
    writer.ub4(0);
    writer.ub4(0);
    writer.u8(0);
    writer.u8(0);
    writer.u8(u8::from(operation.returns_flag()));
    writer.ub4(operation.code());
    writer.u8(0);
    writer.u8(0);
    writer.ub8(operation.source_offset());
    writer.ub8(0);
    writer.u8(u8::from(operation.amount().is_some()));
    for _ in 0..ARRAY_LOB_FIELDS {
        writer.u16_be(0);
    }
    writer.raw(locator);
    if let Some(data) = data {
        writer.u8(MSG_TYPE_LOB_DATA);
        writer.bytes_with_length(data);
    }
    if let Some(amount) = operation.amount() {
        writer.ub8(amount);
    }
    writer
}

#[derive(Debug)]
pub struct LobHandler {
    pub operation: LobOperation,
    pub locator_len: usize,
    pub locator: Option<Vec<u8>>,
    pub data: Option<Vec<u8>>,
    pub amount: Option<i64>,
    pub flag: Option<bool>,
    pub max_data: usize,
}

impl LobHandler {
    pub fn new(operation: LobOperation, locator_len: usize) -> Self {
        Self::with_data_limit(operation, locator_len, usize::MAX)
    }

    pub fn with_data_limit(operation: LobOperation, locator_len: usize, max_data: usize) -> Self {
        Self {
            operation,
            locator_len,
            locator: None,
            data: None,
            amount: None,
            flag: None,
            max_data,
        }
    }
}

impl Handler for LobHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        _caps: &Capabilities,
    ) -> Decoded<Handled> {
        match message_type {
            MSG_TYPE_LOB_DATA => {
                let chunk = reader.bytes()?.unwrap_or_default();
                let total = self
                    .data
                    .as_ref()
                    .map_or(0, Vec::len)
                    .saturating_add(chunk.len());
                if total > self.max_data {
                    return invalid(format!(
                        "server sent {total} bytes of LOB data, more than the {} requested",
                        self.max_data
                    ));
                }
                self.data
                    .get_or_insert_with(Vec::new)
                    .extend_from_slice(&chunk);
            }
            MSG_TYPE_PARAMETER => {
                self.locator = Some(reader.raw(self.locator_len)?.to_vec());
                if self.operation.amount().is_some() {
                    self.amount = Some(reader.sb8()?);
                }
                if self.operation.returns_flag() {
                    self.flag = Some(reader.u8()? != 0);
                }
            }
            _ => return Ok(Handled::NotHandled),
        }
        Ok(Handled::Continue)
    }
}

pub fn value_based_lob(image: &[u8]) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.ub4(u32::from(LOB_QLOCATOR_LEN));
    writer.u8(LOB_QLOCATOR_LEN);
    writer.u16_be(u16::from(LOB_QLOCATOR_LEN) - 2);
    writer.u16_be(LOB_QLOCATOR_VERSION);
    writer.u8(LOB_LOC_FLAGS_VALUE_BASED | LOB_LOC_FLAGS_BLOB | LOB_LOC_FLAGS_ABSTRACT);
    writer.u8(LOB_LOC_FLAGS_INIT);
    writer.u16_be(0);
    writer.u16_be(1);
    writer.u64_be(image.len() as u64);
    writer.u16_be(0);
    writer.u16_be(0);
    writer.u16_be(0);
    writer.u64_be(0);
    writer.u64_be(0);
    writer.bytes_with_length(image);
    writer.into_inner().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_roundTripLocator_when_encodedAndDecoded() {
        let value = LocatorValue {
            size: 1 << 40,
            chunk_size: 8132,
            locator: vec![0, 1, 2, 3, 4, 5, 6, 7, 8],
        };

        let decoded = decode_locator(&encode_locator(&value)).unwrap();

        assert_eq!(decoded, value);
    }

    #[test]
    fn should_returnNone_when_locatorIsNull() {
        let data = [0u8];

        let value = parse_locator_value(&mut Reader::new(&data), ORA_TYPE_CLOB).unwrap();

        assert_eq!(value, None);
    }

    #[test]
    fn should_readDataAndAmount_when_readResponseArrives() {
        let mut handler = LobHandler::new(
            LobOperation::Read {
                offset: 1,
                amount: 3,
            },
            2,
        );
        let data = [3, b'a', b'b', b'c'];
        let params = [9, 9, 1, 3];
        let caps = Capabilities::new();

        handler
            .handle(MSG_TYPE_LOB_DATA, &mut Reader::new(&data), &caps)
            .unwrap();
        handler
            .handle(MSG_TYPE_PARAMETER, &mut Reader::new(&params), &caps)
            .unwrap();

        assert_eq!(handler.data.as_deref(), Some(&b"abc"[..]));
        assert_eq!(handler.locator.as_deref(), Some(&[9u8, 9][..]));
        assert_eq!(handler.amount, Some(3));
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_parsingArbitraryLocator(raw: Vec<u8>) {
            let _ = parse_locator_value(&mut Reader::new(&raw), ORA_TYPE_BLOB);
            let _ = decode_locator(&raw);
        }

        #[test]
        fn should_neverPanic_when_handlingArbitraryLobResponse(raw: Vec<u8>, kind: u8) {
            let mut handler = LobHandler::new(LobOperation::Length, 40);
            let _ = handler.handle(kind, &mut Reader::new(&raw), &Capabilities::new());
        }
    }
}
