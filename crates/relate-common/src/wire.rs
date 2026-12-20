use crate::error::Error;

pub fn patch(buffer: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), Error> {
    let end = at.checked_add(bytes.len());
    let slot = end.and_then(|end| buffer.get_mut(at..end)).ok_or_else(|| {
        Error::encode(format!("cannot patch {} bytes at offset {at}", bytes.len()))
    })?;
    slot.copy_from_slice(bytes);
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub fn rest(&self) -> &'a [u8] {
        self.data.get(self.position..).unwrap_or_default()
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self
            .position
            .checked_add(len)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| self.truncated(len))?;
        let slice = self
            .data
            .get(self.position..end)
            .ok_or_else(|| self.truncated(len))?;
        self.position = end;
        Ok(slice)
    }

    pub fn skip(&mut self, len: usize) -> Result<(), Error> {
        self.take(len).map(|_| ())
    }

    pub fn peek_u8(&self) -> Result<u8, Error> {
        self.data
            .get(self.position)
            .copied()
            .ok_or_else(|| self.truncated(1))
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let slice = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    pub fn u16_be(&mut self) -> Result<u16, Error> {
        self.array().map(u16::from_be_bytes)
    }

    pub fn i16_be(&mut self) -> Result<i16, Error> {
        self.array().map(i16::from_be_bytes)
    }

    pub fn u32_be(&mut self) -> Result<u32, Error> {
        self.array().map(u32::from_be_bytes)
    }

    pub fn i32_be(&mut self) -> Result<i32, Error> {
        self.array().map(i32::from_be_bytes)
    }

    pub fn u64_be(&mut self) -> Result<u64, Error> {
        self.array().map(u64::from_be_bytes)
    }

    pub fn i64_be(&mut self) -> Result<i64, Error> {
        self.array().map(i64::from_be_bytes)
    }

    pub fn u16_le(&mut self) -> Result<u16, Error> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32_le(&mut self) -> Result<u32, Error> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn cstr(&mut self) -> Result<&'a str, Error> {
        let rest = self.rest();
        let len = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| Error::protocol("string is not terminated by a zero byte"))?;
        let bytes = self.take(len)?;
        self.position += 1;
        std::str::from_utf8(bytes).map_err(|_| Error::protocol("string is not valid UTF-8"))
    }

    fn truncated(&self, wanted: usize) -> Error {
        Error::protocol(format!(
            "message truncated: wanted {wanted} bytes at offset {}, {} left",
            self.position,
            self.remaining()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_returnError_when_readingPastEnd() {
        let mut reader = Reader::new(&[0, 1, 2]);

        assert_eq!(reader.u16_be().ok(), Some(1));
        assert!(reader.u16_be().is_err());
        assert!(reader.take(usize::MAX).is_err());
        assert_eq!(reader.u8().ok(), Some(2));
    }

    #[test]
    fn should_readCString_when_terminated() {
        let mut reader = Reader::new(b"abc\0def");

        assert_eq!(reader.cstr().ok(), Some("abc"));
        assert!(reader.cstr().is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_readingArbitraryBytes(data: Vec<u8>, ops: Vec<u8>) {
            let mut reader = Reader::new(&data);
            for op in ops {
                let _ = match op % 5 {
                    0 => reader.u8().map(|_| ()),
                    1 => reader.u32_be().map(|_| ()),
                    2 => reader.cstr().map(|_| ()),
                    3 => reader.take(usize::from(op)).map(|_| ()),
                    _ => reader.i64_be().map(|_| ()),
                };
            }
        }
    }
}
