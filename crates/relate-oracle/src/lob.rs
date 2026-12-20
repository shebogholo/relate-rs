use relate_common::{Error, ErrorKind};
use tracing::Instrument;

use crate::call::CallHandler;
use crate::connection::Connection;
use crate::proto::lob::{LobHandler, LobOperation, lob_request};
use crate::types::{Lob, LobEncoding, decode_lob_text, encode_lob_text, text_units};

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
        self.read_raw(lob, offset, bytes).await
    }

    pub async fn read_clob(
        &mut self,
        lob: &mut Lob,
        offset: u64,
        characters: u64,
    ) -> Result<String, Error> {
        require_kind(lob, true)?;
        let raw = self.read_raw(lob, offset, characters).await?;
        decode_lob_text(lob.encoding(), &raw)
    }

    pub async fn read_blob_to_end(&mut self, lob: &mut Lob) -> Result<Vec<u8>, Error> {
        require_kind(lob, false)?;
        let mut out = Vec::new();
        let mut offset = FIRST_OFFSET;
        loop {
            let chunk = self.read_raw(lob, offset, READ_UNITS_PER_CALL).await?;
            if chunk.is_empty() {
                return Ok(out);
            }
            offset += chunk.len() as u64;
            out.extend_from_slice(&chunk);
        }
    }

    pub async fn read_clob_to_end(&mut self, lob: &mut Lob) -> Result<String, Error> {
        require_kind(lob, true)?;
        let encoding = lob.encoding();
        let mut out = String::new();
        let mut offset = FIRST_OFFSET;
        loop {
            let raw = self.read_raw(lob, offset, READ_UNITS_PER_CALL).await?;
            if raw.is_empty() {
                return Ok(out);
            }
            let text = decode_lob_text(encoding, &raw)?;
            offset += text_units(encoding, &text);
            out.push_str(&text);
        }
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
        let handler = self.lob_call(lob, operation, None).await?;
        Ok(handler.data.unwrap_or_default())
    }

    async fn lob_call(
        &mut self,
        lob: &mut Lob,
        operation: LobOperation,
        data: Option<Vec<u8>>,
    ) -> Result<LobHandler, Error> {
        self.ensure_usable().await?;
        let span = self.span(LOB_OPERATION, None);
        let timeout = self.config.statement_timeout;
        let call = async {
            self.is_busy = true;
            let result = self.lob_exchange(lob, operation, data.as_deref()).await;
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
        let handler = LobHandler::new(operation, lob.locator().len());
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
