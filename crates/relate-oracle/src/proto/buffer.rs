use bytes::{BufMut, BytesMut};
use relate_common::Error;

use super::constants::{
    CHUNK_SIZE, LONG_LENGTH_INDICATOR, MAX_SHORT_LENGTH, NULL_LENGTH_INDICATOR,
};

pub const DEFAULT_MAX_VALUE_SIZE: usize = 64 * 1024 * 1024;
const MAX_CHUNKS: usize = 1 << 20;
const MAX_CHUNKS_PER_MESSAGE: usize = 1 << 20;

#[derive(Debug)]
pub enum DecodeError {
    Incomplete,
    Invalid(Error),
}

impl From<Error> for DecodeError {
    fn from(error: Error) -> Self {
        Self::Invalid(error)
    }
}

pub type Decoded<T> = Result<T, DecodeError>;

pub fn invalid<T>(message: impl Into<String>) -> Decoded<T> {
    Err(DecodeError::Invalid(Error::protocol(message)))
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    position: usize,
    max_value_size: usize,
    needed: usize,
    is_scan_only: bool,
    chunks_seen: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self::with_max_value_size(data, DEFAULT_MAX_VALUE_SIZE)
    }

    pub fn with_max_value_size(data: &'a [u8], max_value_size: usize) -> Self {
        Self {
            data,
            position: 0,
            max_value_size,
            needed: 0,
            is_scan_only: false,
            chunks_seen: 0,
        }
    }

    pub fn is_scan_only(&self) -> bool {
        self.is_scan_only
    }

    pub fn needed(&self) -> usize {
        self.needed
    }

    pub fn note_needed(&mut self, needed: usize) {
        self.needed = self.needed.max(needed);
    }

    pub fn scan_only(&self) -> Self {
        let mut probe = self.clone();
        probe.is_scan_only = true;
        probe
    }

    fn count_chunk(&mut self) -> Decoded<()> {
        self.chunks_seen += 1;
        if self.chunks_seen > MAX_CHUNKS_PER_MESSAGE {
            return invalid(format!(
                "server sent more than {MAX_CHUNKS_PER_MESSAGE} value chunks in one message"
            ));
        }
        Ok(())
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub fn raw(&mut self, len: usize) -> Decoded<&'a [u8]> {
        let end = self
            .position
            .checked_add(len)
            .ok_or(DecodeError::Incomplete)?;
        let Some(slice) = self.data.get(self.position..end) else {
            self.note_needed(end);
            return Err(DecodeError::Incomplete);
        };
        self.position = end;
        Ok(slice)
    }

    pub fn skip(&mut self, len: usize) -> Decoded<()> {
        self.raw(len).map(|_| ())
    }

    pub fn u8(&mut self) -> Decoded<u8> {
        let byte = *self
            .data
            .get(self.position)
            .ok_or(DecodeError::Incomplete)?;
        self.position += 1;
        Ok(byte)
    }

    pub fn peek_u8(&self) -> Decoded<u8> {
        self.data
            .get(self.position)
            .copied()
            .ok_or(DecodeError::Incomplete)
    }

    fn array<const N: usize>(&mut self) -> Decoded<[u8; N]> {
        let slice = self.raw(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    pub fn u16_be(&mut self) -> Decoded<u16> {
        self.array().map(u16::from_be_bytes)
    }

    pub fn u16_le(&mut self) -> Decoded<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32_be(&mut self) -> Decoded<u32> {
        self.array().map(u32::from_be_bytes)
    }

    fn universal(&mut self, max_len: u8, allow_negative: bool) -> Decoded<(bool, u64)> {
        let first = self.u8()?;
        let is_negative = first & 0x80 != 0;
        let len = first & 0x7f;
        if is_negative && !allow_negative {
            return invalid("unexpected negative integer in unsigned field");
        }
        if len > max_len {
            return invalid(format!("integer length {len} exceeds maximum {max_len}"));
        }
        let mut value: u64 = 0;
        for byte in self.raw(usize::from(len))? {
            value = (value << 8) | u64::from(*byte);
        }
        Ok((is_negative, value))
    }

    pub fn ub1(&mut self) -> Decoded<u8> {
        self.u8()
    }

    pub fn ub2(&mut self) -> Decoded<u16> {
        self.universal(2, false).map(|(_, value)| value as u16)
    }

    pub fn ub4(&mut self) -> Decoded<u32> {
        self.universal(4, false).map(|(_, value)| value as u32)
    }

    pub fn ub8(&mut self) -> Decoded<u64> {
        self.universal(8, false).map(|(_, value)| value)
    }

    pub fn sb2(&mut self) -> Decoded<i16> {
        self.universal(2, true)
            .map(|(is_negative, value)| apply_sign(is_negative, value) as i16)
    }

    pub fn sb4(&mut self) -> Decoded<i32> {
        self.universal(4, true)
            .map(|(is_negative, value)| apply_sign(is_negative, value) as i32)
    }

    pub fn sb8(&mut self) -> Decoded<i64> {
        self.universal(8, true)
            .map(|(is_negative, value)| apply_sign(is_negative, value))
    }

    pub fn bytes(&mut self) -> Decoded<Option<Vec<u8>>> {
        let first = self.u8()?;
        match first {
            0 | NULL_LENGTH_INDICATOR => Ok(None),
            LONG_LENGTH_INDICATOR => self.chunked().map(Some),
            len if self.is_scan_only => self.skip(usize::from(len)).map(|()| Some(Vec::new())),
            len => self.raw(usize::from(len)).map(|slice| Some(slice.to_vec())),
        }
    }

    pub fn skip_bytes(&mut self) -> Decoded<()> {
        let first = self.u8()?;
        match first {
            LONG_LENGTH_INDICATOR => self.skip_chunked(),
            len => self.skip(usize::from(len)),
        }
    }

    fn chunked(&mut self) -> Decoded<Vec<u8>> {
        let mut probe = self.clone();
        let total = probe.chunked_len();
        self.note_needed(probe.needed);
        let total = total?;
        if self.is_scan_only {
            *self = Reader {
                is_scan_only: true,
                ..probe
            };
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(total);
        for _ in 0..MAX_CHUNKS {
            let len = self.ub4()? as usize;
            if len == 0 {
                return Ok(out);
            }
            out.extend_from_slice(self.raw(len)?);
        }
        invalid("too many chunks in long value")
    }

    fn chunked_len(&mut self) -> Decoded<usize> {
        let mut total: usize = 0;
        for _ in 0..MAX_CHUNKS {
            self.count_chunk()?;
            let len = self.ub4()? as usize;
            if len == 0 {
                return Ok(total);
            }
            total = total.saturating_add(len);
            if total > self.max_value_size {
                return invalid(format!(
                    "server sent a value larger than the configured maximum of {} bytes",
                    self.max_value_size
                ));
            }
            self.skip(len)?;
        }
        invalid("too many chunks in long value")
    }

    fn skip_chunked(&mut self) -> Decoded<()> {
        for _ in 0..MAX_CHUNKS {
            self.count_chunk()?;
            let len = self.ub4()? as usize;
            if len == 0 {
                return Ok(());
            }
            self.skip(len)?;
        }
        invalid("too many chunks in long value")
    }

    pub fn bytes_with_length(&mut self) -> Decoded<Option<Vec<u8>>> {
        match self.ub4()? {
            0 => Ok(None),
            _ => self.bytes(),
        }
    }

    pub fn skip_bytes_with_length(&mut self) -> Decoded<()> {
        match self.ub4()? {
            0 => Ok(()),
            _ => self.skip_bytes(),
        }
    }

    pub fn str(&mut self) -> Decoded<Option<String>> {
        match self.bytes()? {
            None => Ok(None),
            Some(raw) => utf8(raw).map(Some),
        }
    }

    pub fn str_with_length(&mut self) -> Decoded<Option<String>> {
        match self.ub4()? {
            0 => Ok(None),
            _ => self.str(),
        }
    }

    pub fn null_terminated(&mut self) -> Decoded<&'a [u8]> {
        let rest = self.data.get(self.position..).unwrap_or_default();
        let len = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(DecodeError::Incomplete)?;
        let slice = self.raw(len)?;
        self.skip(1)?;
        Ok(slice)
    }
}

fn apply_sign(is_negative: bool, value: u64) -> i64 {
    let signed = value as i64;
    if is_negative {
        signed.wrapping_neg()
    } else {
        signed
    }
}

pub fn utf8(raw: Vec<u8>) -> Decoded<String> {
    String::from_utf8(raw).map_err(|_| {
        DecodeError::Invalid(Error::protocol("server sent text that is not valid UTF-8"))
    })
}

#[derive(Debug, Default)]
pub struct Writer {
    buf: BytesMut,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn into_inner(self) -> BytesMut {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn u8(&mut self, value: u8) {
        self.buf.put_u8(value);
    }

    pub fn u16_be(&mut self, value: u16) {
        self.buf.put_u16(value);
    }

    pub fn u16_le(&mut self, value: u16) {
        self.buf.put_u16_le(value);
    }

    pub fn u32_be(&mut self, value: u32) {
        self.buf.put_u32(value);
    }

    pub fn u64_be(&mut self, value: u64) {
        self.buf.put_u64(value);
    }

    pub fn raw(&mut self, data: &[u8]) {
        self.buf.put_slice(data);
    }

    pub fn ub2(&mut self, value: u16) {
        self.ub8(u64::from(value));
    }

    pub fn ub4(&mut self, value: u32) {
        self.ub8(u64::from(value));
    }

    pub fn ub8(&mut self, value: u64) {
        if value == 0 {
            self.u8(0);
        } else if let Ok(byte) = u8::try_from(value) {
            self.u8(1);
            self.u8(byte);
        } else if let Ok(short) = u16::try_from(value) {
            self.u8(2);
            self.u16_be(short);
        } else if let Ok(word) = u32::try_from(value) {
            self.u8(4);
            self.u32_be(word);
        } else {
            self.u8(8);
            self.u64_be(value);
        }
    }

    pub fn bytes_with_length(&mut self, data: &[u8]) {
        if data.len() <= MAX_SHORT_LENGTH {
            self.u8(data.len() as u8);
            self.raw(data);
            return;
        }
        self.u8(LONG_LENGTH_INDICATOR);
        for chunk in data.chunks(CHUNK_SIZE) {
            self.ub4(chunk.len() as u32);
            self.raw(chunk);
        }
        self.ub4(0);
    }

    pub fn bytes_with_two_lengths(&mut self, data: Option<&[u8]>) {
        match data {
            None => self.ub4(0),
            Some(data) => {
                self.ub4(data.len() as u32);
                if !data.is_empty() {
                    self.bytes_with_length(data);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    fn long_value(len: usize) -> Vec<u8> {
        let mut writer = Writer::new();
        writer.bytes_with_length(&vec![7u8; len]);
        writer.into_inner().to_vec()
    }

    #[test]
    fn should_parseInLinearTime_when_largeValueArrivesPacketByPacket() {
        let data = long_value(16 * 1024 * 1024);
        let started = std::time::Instant::now();
        let mut parsed = None;

        for end in (8 * 1024..=data.len())
            .step_by(8 * 1024)
            .chain([data.len()])
        {
            let mut reader = Reader::with_max_value_size(&data[..end], usize::MAX);
            if let Ok(value) = reader.bytes() {
                parsed = value;
                break;
            }
        }

        assert_eq!(parsed.map(|value| value.len()), Some(16 * 1024 * 1024));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
    }

    use super::*;

    #[test]
    fn should_roundTripUniversalIntegers_when_writtenAndRead() {
        let mut writer = Writer::new();
        for value in [
            0u64,
            1,
            255,
            256,
            65535,
            65536,
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            writer.ub8(value);
        }
        let data = writer.into_inner();

        let mut reader = Reader::new(&data);

        for value in [
            0u64,
            1,
            255,
            256,
            65535,
            65536,
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            assert_eq!(reader.ub8().unwrap(), value);
        }
        assert!(reader.is_empty());
    }

    #[test]
    fn should_reportIncomplete_when_bytesMissing() {
        let mut reader = Reader::new(&[4, 0, 0]);

        let result = reader.ub4();

        assert!(matches!(result, Err(DecodeError::Incomplete)));
    }

    #[test]
    fn should_rejectOversizedInteger_when_lengthTooLong() {
        let mut reader = Reader::new(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

        let result = reader.ub8();

        assert!(matches!(result, Err(DecodeError::Invalid(_))));
    }

    #[test]
    fn should_readChunkedBytes_when_longIndicatorUsed() {
        let mut writer = Writer::new();
        let payload = vec![7u8; 70_000];
        writer.bytes_with_length(&payload);
        let data = writer.into_inner();

        let mut reader = Reader::new(&data);

        assert_eq!(reader.bytes().unwrap(), Some(payload));
        assert!(reader.is_empty());
    }

    #[test]
    fn should_readNegativeSignedInteger_when_signBitSet() {
        let mut reader = Reader::new(&[0x81, 5]);

        assert_eq!(reader.sb4().unwrap(), -5);
    }

    #[test]
    fn should_rejectValue_when_chunksExceedLimit() {
        let mut writer = Writer::new();
        writer.u8(LONG_LENGTH_INDICATOR);
        writer.ub4(u32::MAX);
        let data = writer.into_inner();

        let mut reader = Reader::with_max_value_size(&data, 1024);

        assert!(matches!(reader.bytes(), Err(DecodeError::Invalid(_))));
    }

    #[test]
    fn should_rejectValue_when_totalOfChunksExceedsLimit() {
        let mut writer = Writer::new();
        writer.u8(LONG_LENGTH_INDICATOR);
        for _ in 0..3 {
            writer.ub4(600);
            writer.raw(&[0u8; 600]);
        }
        writer.ub4(0);
        let data = writer.into_inner();

        let mut reader = Reader::with_max_value_size(&data, 1024);

        assert!(matches!(reader.bytes(), Err(DecodeError::Invalid(_))));
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_readingArbitraryBytes(data: Vec<u8>, ops: Vec<u8>) {
            let mut reader = Reader::new(&data);
            for op in ops {
                let _ = match op % 7 {
                    0 => reader.ub4().map(|_| ()),
                    1 => reader.bytes().map(|_| ()),
                    2 => reader.sb8().map(|_| ()),
                    3 => reader.str_with_length().map(|_| ()),
                    4 => reader.skip_bytes().map(|_| ()),
                    5 => reader.null_terminated().map(|_| ()),
                    _ => reader.u32_be().map(|_| ()),
                };
            }
        }
    }
}
