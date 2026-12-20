use relate_common::{Error, ErrorKind};
use tracing::Instrument;

use crate::call::CallHandler;
use crate::connection::Connection;
use crate::proto::lob::{LobHandler, LobOperation, lob_request};
use crate::types::{Lob, LobEncoding, LobKind, decode_lob_text, encode_lob_text};

const LOB_OPERATION: &str = "LOB";
const FIRST_OFFSET: u64 = 1;
const READ_UNITS_PER_CALL: u64 = 1 << 20;

impl Connection {
    pub async fn lob_length(&mut self, lob: &mut Lob) -> Result<u64, Error> {
        let handler = self.lob_call(lob, LobOperation::Length, None).await?;
        amount(&handler)
    }

    pub async fn lob_chunk_size(&mut self, lob: &mut Lob) -> Result<u64, Error> {
        let handler = self.lob_call(lob, LobOperation::ChunkSize, None).await?;
        amount(&handler)
    }

    pub async fn read_blob(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        bytes: u64,
    ) -> Result<Vec<u8>, Error> {
        require_kind(lob, false)?;
        self.with_bfile_open(lob, async move |conn: &mut Self, lob: &mut Lob| {
            conn.read_raw(lob, offset, bytes).await
        })
        .await
    }

    pub async fn read_clob(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        characters: u64,
    ) -> Result<String, Error> {
        require_kind(lob, true)?;
        let encoding = lob.encoding();
        let mut raw = self.read_raw(lob, offset, characters).await?;
        if starts_with_low_surrogate(encoding, &raw) {
            return Err(Error::new(
                ErrorKind::Decode,
                format!("offset {offset} points into the middle of a surrogate pair; start one unit earlier"),
            )
            .with_connection_usable(true));
        }
        if ends_with_high_surrogate(encoding, &raw) {
            let next = offset + units_in(encoding, &raw);
            raw.extend(self.read_raw(lob, next, 1).await?);
        }
        decode_lob_text(encoding, &raw)
    }

    pub async fn read_blob_to_end(&mut self, lob: &mut Lob) -> Result<Vec<u8>, Error> {
        require_kind(lob, false)?;
        self.with_bfile_open(lob, async |conn: &mut Self, lob: &mut Lob| {
            conn.read_blob_whole(lob).await
        })
        .await
    }

    async fn read_blob_whole(&mut self, lob: &mut Lob) -> Result<Vec<u8>, Error> {
        let length = self.bounded_length(lob, 1).await?;
        let mut out = Vec::with_capacity(length as usize);
        let mut offset = FIRST_OFFSET;
        while (out.len() as u64) < length {
            let wanted = (length - out.len() as u64).min(READ_UNITS_PER_CALL);
            let chunk = self.read_raw(lob, offset, wanted).await?;
            if chunk.is_empty() {
                break;
            }
            offset += chunk.len() as u64;
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub async fn read_clob_to_end(&mut self, lob: &mut Lob) -> Result<String, Error> {
        require_kind(lob, true)?;
        let encoding = lob.encoding();
        let length = self
            .bounded_length(lob, max_bytes_per_unit(encoding))
            .await?;
        let mut raw = Vec::new();
        let mut units = 0;
        while units < length {
            let wanted = (length - units).min(READ_UNITS_PER_CALL);
            let chunk = self.read_raw(lob, FIRST_OFFSET + units, wanted).await?;
            if chunk.is_empty() {
                break;
            }
            units += units_in(encoding, &chunk);
            raw.extend_from_slice(&chunk);
        }
        decode_lob_text(encoding, &raw)
    }

    async fn bounded_length(&mut self, lob: &mut Lob, bytes_per_unit: u64) -> Result<u64, Error> {
        let length = self.lob_length(lob).await?;
        let limit = self.config.max_value_size as u64;
        if length.saturating_mul(bytes_per_unit) > limit {
            return Err(Error::new(
                ErrorKind::Decode,
                format!("LOB holds {length} units, more than max_value_size ({limit} bytes); read it in pieces"),
            )
            .with_connection_usable(true));
        }
        Ok(length)
    }

    pub async fn write_blob(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        data: &[u8],
    ) -> Result<(), Error> {
        require_kind(lob, false)?;
        self.lob_call(
            lob,
            LobOperation::Write {
                offset: checked(offset)?,
            },
            Some(data.to_vec()),
        )
        .await
        .map(|_| ())
    }

    pub async fn write_clob(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        text: &str,
    ) -> Result<(), Error> {
        require_kind(lob, true)?;
        let data = encode_lob_text(lob.encoding(), text);
        self.lob_call(
            lob,
            LobOperation::Write {
                offset: checked(offset)?,
            },
            Some(data),
        )
        .await
        .map(|_| ())
    }

    pub async fn trim_lob(&mut self, lob: &mut Lob, new_length: u64) -> Result<(), Error> {
        self.lob_call(
            lob,
            LobOperation::Trim {
                new_size: new_length,
            },
            None,
        )
        .await
        .map(|_| ())
    }

    pub async fn bfile_exists(&mut self, lob: &mut Lob) -> Result<bool, Error> {
        require_bfile(lob)?;
        flag(&self.lob_call(lob, LobOperation::FileExists, None).await?)
    }

    pub async fn bfile_is_open(&mut self, lob: &mut Lob) -> Result<bool, Error> {
        require_bfile(lob)?;
        flag(&self.lob_call(lob, LobOperation::FileIsOpen, None).await?)
    }

    pub async fn open_bfile(&mut self, lob: &mut Lob) -> Result<(), Error> {
        require_bfile(lob)?;
        self.lob_call(lob, LobOperation::FileOpen, None)
            .await
            .map(|_| ())
    }

    pub async fn close_bfile(&mut self, lob: &mut Lob) -> Result<(), Error> {
        require_bfile(lob)?;
        self.lob_call(lob, LobOperation::FileClose, None)
            .await
            .map(|_| ())
    }

    async fn with_bfile_open<T>(
        &mut self,
        lob: &mut Lob,
        read: impl AsyncFnOnce(&mut Self, &mut Lob) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if lob.kind() != LobKind::Bfile || self.bfile_is_open(lob).await? {
            return read(self, lob).await;
        }
        self.open_bfile(lob).await?;
        let result = read(self, lob).await;
        let closed = self.close_bfile(lob).await;
        let value = result?;
        closed?;
        Ok(value)
    }

    pub async fn free_lob(&mut self, mut lob: Lob) -> Result<(), Error> {
        if !lob.is_temporary() {
            return Ok(());
        }
        self.lob_call(&mut lob, LobOperation::FreeTemporary, None)
            .await
            .map(|_| ())
    }

    async fn read_raw(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        amount: u64,
    ) -> Result<Vec<u8>, Error> {
        let operation = LobOperation::Read {
            offset: checked(offset)?,
            amount,
        };
        let limit = amount
            .saturating_mul(max_bytes_per_unit(lob.encoding()))
            .min(self.config.max_value_size as u64) as usize;
        let handler = self.lob_call_limited(lob, operation, None, limit).await?;
        Ok(handler.data.unwrap_or_default())
    }

    async fn lob_call(
        &mut self,
        lob: &mut Lob,
        operation: LobOperation,
        data: Option<Vec<u8>>,
    ) -> Result<LobHandler, Error> {
        self.lob_call_limited(lob, operation, data, usize::MAX)
            .await
    }

    async fn lob_call_limited(
        &mut self,
        lob: &mut Lob,
        operation: LobOperation,
        data: Option<Vec<u8>>,
        max_data: usize,
    ) -> Result<LobHandler, Error> {
        self.ensure_usable().await?;
        self.is_cancel_conclusive = false;
        let span = self.span(LOB_OPERATION, None);
        let timeout = self.config.statement_timeout;
        let call = async {
            self.is_busy = true;
            let result = self
                .lob_exchange(lob, operation, data.as_deref(), max_data)
                .await;
            self.is_busy = false;
            result
        }
        .instrument(span.clone());
        match timeout {
            None => call.await,
            Some(limit) => match tokio::time::timeout(limit, call).await {
                Ok(result) => result,
                Err(_) => Err(self.timed_out(limit).instrument(span).await),
            },
        }
    }

    async fn lob_exchange(
        &mut self,
        lob: &mut Lob,
        operation: LobOperation,
        data: Option<&[u8]>,
        max_data: usize,
    ) -> Result<LobHandler, Error> {
        let cursors = self.take_cursor_closes();
        let body = lob_request(
            &self.caps,
            &mut self.sequence,
            operation,
            lob.locator(),
            data,
            &cursors,
        );
        let handler = LobHandler::with_data_limit(operation, lob.locator().len(), max_data);
        let (outcome, handler) = match self
            .exchange(body, CallHandler::Lob(Box::new(handler)))
            .await?
        {
            (outcome, CallHandler::Lob(handler)) => (outcome, *handler),
            _ => return Err(Error::protocol("LOB call returned an unexpected handler")),
        };
        self.check_server_error(&outcome)?;
        let mut handler = handler;
        if let Some(locator) = handler.locator.take() {
            lob.set_locator(locator);
        }
        Ok(handler)
    }
}

fn amount(handler: &LobHandler) -> Result<u64, Error> {
    handler
        .amount
        .and_then(|value| u64::try_from(value).ok())
        .ok_or_else(|| Error::protocol("server did not return the LOB amount"))
}

fn flag(handler: &LobHandler) -> Result<bool, Error> {
    handler
        .flag
        .ok_or_else(|| Error::protocol("server did not return the BFILE status"))
}

fn require_bfile(lob: &Lob) -> Result<(), Error> {
    if lob.kind() != LobKind::Bfile {
        return Err(
            Error::new(ErrorKind::Decode, "this operation needs a BFILE")
                .with_connection_usable(true),
        );
    }
    Ok(())
}

fn checked(offset: u64) -> Result<u64, Error> {
    if offset < FIRST_OFFSET {
        return Err(
            Error::new(ErrorKind::Config, "LOB offsets start at 1").with_connection_usable(true)
        );
    }
    Ok(offset)
}

fn require_kind(lob: &Lob, wants_text: bool) -> Result<(), Error> {
    if lob.is_text() != wants_text || lob.encoding() == LobEncoding::Binary && wants_text {
        let expected = if wants_text {
            "CLOB or NCLOB"
        } else {
            "BLOB or BFILE"
        };
        return Err(Error::new(
            ErrorKind::Decode,
            format!("this operation needs a {expected}"),
        )
        .with_connection_usable(true));
    }
    Ok(())
}

const UTF16_UNIT: usize = 2;
const MAX_UTF8_BYTES_PER_CHAR: u64 = 4;
const HIGH_SURROGATES: std::ops::RangeInclusive<u16> = 0xD800..=0xDBFF;
const LOW_SURROGATES: std::ops::RangeInclusive<u16> = 0xDC00..=0xDFFF;

fn max_bytes_per_unit(encoding: LobEncoding) -> u64 {
    match encoding {
        LobEncoding::Binary => 1,
        LobEncoding::Utf16Be | LobEncoding::Utf16Le => UTF16_UNIT as u64,
        LobEncoding::Utf8 => MAX_UTF8_BYTES_PER_CHAR,
    }
}

fn units_in(encoding: LobEncoding, raw: &[u8]) -> u64 {
    match encoding {
        LobEncoding::Utf16Be | LobEncoding::Utf16Le => (raw.len() / UTF16_UNIT) as u64,
        LobEncoding::Utf8 => String::from_utf8_lossy(raw).chars().count() as u64,
        LobEncoding::Binary => raw.len() as u64,
    }
}

fn utf16_unit(encoding: LobEncoding, pair: [u8; 2]) -> Option<u16> {
    match encoding {
        LobEncoding::Utf16Be => Some(u16::from_be_bytes(pair)),
        LobEncoding::Utf16Le => Some(u16::from_le_bytes(pair)),
        _ => None,
    }
}

fn ends_with_high_surrogate(encoding: LobEncoding, raw: &[u8]) -> bool {
    let Some(tail) = raw
        .len()
        .checked_sub(UTF16_UNIT)
        .and_then(|start| raw.get(start..))
    else {
        return false;
    };
    let pair = [
        tail.first().copied().unwrap_or(0),
        tail.get(1).copied().unwrap_or(0),
    ];
    utf16_unit(encoding, pair).is_some_and(|unit| HIGH_SURROGATES.contains(&unit))
}

fn starts_with_low_surrogate(encoding: LobEncoding, raw: &[u8]) -> bool {
    let (Some(first), Some(second)) = (raw.first(), raw.get(1)) else {
        return false;
    };
    utf16_unit(encoding, [*first, *second]).is_some_and(|unit| LOW_SURROGATES.contains(&unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_detectSplitSurrogatePair_when_readEndsOrStartsMidCharacter() {
        let crab: Vec<u8> = "🦀".encode_utf16().flat_map(u16::to_be_bytes).collect();

        assert!(ends_with_high_surrogate(LobEncoding::Utf16Be, &crab[..2]));
        assert!(!ends_with_high_surrogate(LobEncoding::Utf16Be, &crab));
        assert!(starts_with_low_surrogate(LobEncoding::Utf16Be, &crab[2..]));
        assert!(!starts_with_low_surrogate(LobEncoding::Utf8, &crab[2..]));
        assert_eq!(units_in(LobEncoding::Utf16Be, &crab), 2);
    }
}
