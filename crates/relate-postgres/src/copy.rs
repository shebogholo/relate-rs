use bytes::Bytes;
use relate_common::{DatabaseError, Error, ErrorKind};

use crate::connection::{Connection, unexpected};
use crate::proto::backend::Message;
use crate::proto::frontend;
use crate::query::affected_rows;

#[derive(Debug)]
pub struct CopyIn<'c> {
    connection: &'c mut Connection,
}

#[derive(Debug)]
pub struct CopyOut<'c> {
    connection: &'c mut Connection,
    is_done: bool,
}

impl Connection {
    async fn start_copy(&mut self, sql: &str, expect_in: bool) -> Result<(), Error> {
        self.prepare_for_call().await?;
        self.begin_exchange();
        frontend::query(&mut self.write_buf, sql)?;
        self.pending_syncs += 1;
        self.flush().await?;
        let first_error = match self.read_message().await? {
            Message::CopyInResponse if expect_in => {
                self.is_copy_in = true;
                return Ok(());
            }
            Message::CopyOutResponse if !expect_in => return Ok(()),
            Message::ErrorResponse(error) => Some(error),
            Message::CopyBothResponse => {
                let error = Error::new(
                    ErrorKind::Unsupported,
                    "server started a COPY BOTH (replication) stream, which relate does not support; the connection was closed",
                );
                return Err(self.fail(error));
            }
            Message::CopyInResponse => {
                frontend::copy_fail(&mut self.write_buf, "expected COPY TO STDOUT")?;
                self.flush().await?;
                None
            }
            _ => None,
        };
        let result = self.read_until_ready(first_error).await;
        self.end_exchange();
        result?;
        let direction = if expect_in {
            "COPY ... FROM STDIN"
        } else {
            "COPY ... TO STDOUT"
        };
        Err(Error::encode(format!(
            "this call needs a {direction} statement"
        )))
    }

    pub async fn copy_in(&mut self, sql: &str) -> Result<CopyIn<'_>, Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.start_copy(sql, true))?;
        Ok(CopyIn { connection: self })
    }

    pub async fn copy_out(&mut self, sql: &str) -> Result<CopyOut<'_>, Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.start_copy(sql, false))?;
        Ok(CopyOut {
            connection: self,
            is_done: false,
        })
    }
}

impl CopyIn<'_> {
    pub async fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.send_untimed(data))
    }

    async fn send_untimed(&mut self, data: &[u8]) -> Result<(), Error> {
        frontend::copy_data(&mut self.connection.write_buf, data)?;
        self.connection.flush_if_large().await
    }

    pub async fn finish(mut self) -> Result<u64, Error> {
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.finish_untimed())
    }

    async fn finish_untimed(&mut self) -> Result<u64, Error> {
        frontend::copy_done(&mut self.connection.write_buf);
        self.connection.is_copy_in = false;
        self.connection.flush().await?;
        let mut affected = 0;
        let mut first_error: Option<DatabaseError> = None;
        while self.connection.pending_syncs > 0 {
            match self.connection.read_message().await? {
                Message::CommandComplete(tag) => affected = affected_rows(&tag),
                Message::ErrorResponse(error) if first_error.is_none() => first_error = Some(error),
                _ => {}
            }
        }
        self.connection.end_exchange();
        match first_error {
            Some(error) => Err(crate::connection::database_error(error)),
            None => Ok(affected),
        }
    }

    pub async fn abort(mut self, reason: &str) -> Result<(), Error> {
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.abort_untimed(reason))
    }

    async fn abort_untimed(&mut self, reason: &str) -> Result<(), Error> {
        frontend::copy_fail(&mut self.connection.write_buf, reason)?;
        self.connection.is_copy_in = false;
        self.connection.flush().await?;
        while self.connection.pending_syncs > 0 {
            self.connection.read_message().await?;
        }
        self.connection.end_exchange();
        Ok(())
    }
}

impl CopyOut<'_> {
    pub async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.next_untimed())
    }

    async fn next_untimed(&mut self) -> Result<Option<Bytes>, Error> {
        if self.is_done {
            return Ok(None);
        }
        loop {
            match self.connection.read_message().await? {
                Message::CopyData(data) => return Ok(Some(data)),
                Message::CopyDone | Message::CommandComplete(_) => {}
                Message::ErrorResponse(error) => {
                    self.is_done = true;
                    let result = self.connection.read_until_ready(Some(error)).await;
                    self.connection.end_exchange();
                    return result.map(|_| None);
                }
                Message::ReadyForQuery(_) => {
                    self.is_done = true;
                    self.connection.end_exchange();
                    return Ok(None);
                }
                other => return Err(self.connection.fail(unexpected(&other))),
            }
        }
    }
}
