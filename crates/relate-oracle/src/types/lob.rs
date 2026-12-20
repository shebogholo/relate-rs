use relate_common::Error;

use super::{Column, FromSql, OracleType};
use crate::proto::constants::*;
use crate::proto::lob::{LocatorValue, decode_locator};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobKind {
    Clob,
    NClob,
    Blob,
    Bfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LobEncoding {
    Utf8,
    Utf16Be,
    Utf16Le,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lob {
    kind: LobKind,
    value: LocatorValue,
}

impl Lob {
    pub fn kind(&self) -> LobKind {
        self.kind
    }

    pub fn fetched_size(&self) -> u64 {
        self.value.size
    }

    pub fn chunk_size(&self) -> u32 {
        self.value.chunk_size
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, LobKind::Clob | LobKind::NClob)
    }

    pub fn bfile_name(&self) -> Result<(String, String), Error> {
        if self.kind != LobKind::Bfile {
            return Err(Error::decode("only a BFILE has a directory and file name"));
        }
        let mut reader = relate_common::wire::Reader::new(
            self.value
                .locator
                .get(LOB_LOC_FIXED_OFFSET..)
                .unwrap_or_default(),
        );
        let directory_len = usize::from(reader.u16_be()?);
        let directory = String::from_utf8(reader.take(directory_len)?.to_vec())
            .map_err(|_| Error::decode("BFILE directory name is not UTF-8"))?;
        let file_len = usize::from(reader.u16_be()?);
        let file = String::from_utf8(reader.take(file_len)?.to_vec())
            .map_err(|_| Error::decode("BFILE file name is not UTF-8"))?;
        Ok((directory, file))
    }

    pub(crate) fn locator(&self) -> &[u8] {
        &self.value.locator
    }

    pub(crate) fn set_locator(&mut self, locator: Vec<u8>) {
        if locator.len() == self.value.locator.len() {
            self.value.locator = locator;
        }
    }

    pub(crate) fn encoding(&self) -> LobEncoding {
        if !self.is_text() {
            return LobEncoding::Binary;
        }
        if self.kind == LobKind::NClob {
            return LobEncoding::Utf16Be;
        }
        let flag = |offset: usize| self.value.locator.get(offset).copied().unwrap_or(0);
        if flag(LOB_LOC_OFFSET_FLAG_3) & LOB_LOC_FLAGS_VAR_LENGTH_CHARSET == 0 {
            return LobEncoding::Utf8;
        }
        if flag(LOB_LOC_OFFSET_FLAG_4) & LOB_LOC_FLAGS_LITTLE_ENDIAN != 0 {
            LobEncoding::Utf16Le
        } else {
            LobEncoding::Utf16Be
        }
    }

    pub(crate) fn is_temporary(&self) -> bool {
        let flag = |offset: usize| self.value.locator.get(offset).copied().unwrap_or(0);
        flag(LOB_LOC_OFFSET_FLAG_1) & LOB_LOC_FLAGS_ABSTRACT != 0
            || flag(LOB_LOC_OFFSET_FLAG_4) & LOB_LOC_FLAGS_TEMP != 0
    }
}

impl Lob {
    pub(crate) fn from_locator(kind: LobKind, encoded: &[u8]) -> Result<Self, Error> {
        Ok(Self {
            kind,
            value: decode_locator(encoded)?,
        })
    }
}

impl FromSql for Lob {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let kind = match column.oracle_type {
            OracleType::Clob => LobKind::Clob,
            OracleType::NClob => LobKind::NClob,
            OracleType::Blob => LobKind::Blob,
            OracleType::Bfile => LobKind::Bfile,
            _ => {
                return Err(Error::decode(format!(
                    "column {} is not a LOB",
                    column.name
                )));
            }
        };
        if !column.is_locator {
            return Err(Error::decode(format!(
                "column {} was fetched inline; run the query with lob_locators() to get a Lob",
                column.name
            )));
        }
        let value = decode_locator(super::require(column, raw)?)?;
        Ok(Self { kind, value })
    }

    fn accepts_locator() -> bool {
        true
    }
}

pub(crate) fn encode_text(encoding: LobEncoding, text: &str) -> Vec<u8> {
    match encoding {
        LobEncoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        LobEncoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        LobEncoding::Utf8 | LobEncoding::Binary => text.as_bytes().to_vec(),
    }
}

pub(crate) fn decode_text(encoding: LobEncoding, raw: &[u8]) -> Result<String, Error> {
    let invalid = || Error::decode("LOB data is not valid text in its character set");
    match encoding {
        LobEncoding::Utf8 | LobEncoding::Binary => {
            String::from_utf8(raw.to_vec()).map_err(|_| invalid())
        }
        LobEncoding::Utf16Be | LobEncoding::Utf16Le => {
            let (pairs, rest) = raw.as_chunks::<2>();
            if !rest.is_empty() {
                return Err(invalid());
            }
            let units: Vec<u16> = pairs
                .iter()
                .map(|pair| match encoding {
                    LobEncoding::Utf16Le => u16::from_le_bytes(*pair),
                    _ => u16::from_be_bytes(*pair),
                })
                .collect();
            String::from_utf16(&units).map_err(|_| invalid())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_roundTripText_when_encodingIsUtf16() {
        for encoding in [
            LobEncoding::Utf16Be,
            LobEncoding::Utf16Le,
            LobEncoding::Utf8,
        ] {
            let text = "héllo 🦀";

            let decoded = decode_text(encoding, &encode_text(encoding, text)).unwrap();

            assert_eq!(decoded, text);
        }
    }
}
