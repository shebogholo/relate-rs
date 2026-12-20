use std::sync::Arc;

use relate_common::{DatabaseError, Error};

use crate::connection::{Connection, unexpected};
use crate::proto::backend::Message;
use crate::proto::frontend;
use crate::query::{Params, UNNAMED};
use crate::row::{Column, Row};

#[derive(Debug)]
pub struct RowStream<'c> {
    connection: &'c mut Connection,
    columns: Arc<[Column]>,
    fetch_size: i32,
    is_done: bool,
}

impl Connection {
    pub async fn query_stream(
        &mut self,
        sql: &str,
        params: Params<'_>,
    ) -> Result<RowStream<'_>, Error> {
        let limit = self.config.statement_timeout;
        let (columns, fetch_size) =
            crate::call::timed!(self, limit, self.start_stream(sql, params))?;
        Ok(RowStream {
            columns,
            connection: self,
            fetch_size,
            is_done: false,
        })
    }

    async fn start_stream(
        &mut self,
        sql: &str,
        params: Params<'_>,
    ) -> Result<(Arc<[Column]>, i32), Error> {
        self.prepare_for_call().await?;
        let statement = self.prepare_cached(sql).await?;
        self.encode_bind(UNNAMED, &statement, params)?;
        self.queue_evicted_closes()?;
        let fetch_size = i32::try_from(self.config.fetch_size).unwrap_or(i32::MAX);
        self.begin_exchange();
        self.needs_sync = true;
        frontend::execute(&mut self.write_buf, UNNAMED, fetch_size)?;
        frontend::flush(&mut self.write_buf);
        self.flush().await?;
        Ok((statement.shared_columns(), fetch_size))
    }
}

impl RowStream<'_> {
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub async fn try_next(&mut self) -> Result<Option<Row>, Error> {
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.try_next_untimed())
    }

    async fn try_next_untimed(&mut self) -> Result<Option<Row>, Error> {
        if self.is_done {
            return Ok(None);
        }
        loop {
            match self.connection.read_message().await? {
                Message::DataRow(data) => {
                    return match Row::new(self.columns.clone(), data) {
                        Ok(row) => Ok(Some(row)),
                        Err(error) => Err(self.connection.fail(error)),
                    };
                }
                Message::PortalSuspended => self.fetch_more().await?,
                Message::CommandComplete(_) | Message::EmptyQueryResponse => {
                    return self.finish(None).await.map(|_| None);
                }
                Message::ErrorResponse(error) => {
                    return self.finish(Some(error)).await.map(|_| None);
                }
                Message::BindComplete | Message::CloseComplete => {}
                other => return Err(self.connection.fail(unexpected(&other))),
            }
        }
    }

    async fn fetch_more(&mut self) -> Result<(), Error> {
        frontend::execute(&mut self.connection.write_buf, UNNAMED, self.fetch_size)?;
        frontend::flush(&mut self.connection.write_buf);
        self.connection.flush().await
    }

    async fn finish(&mut self, error: Option<DatabaseError>) -> Result<(), Error> {
        self.is_done = true;
        frontend::sync(&mut self.connection.write_buf);
        self.connection.needs_sync = false;
        self.connection.pending_syncs += 1;
        self.connection.flush().await?;
        let result = self.connection.read_until_ready(error).await;
        self.connection.end_exchange();
        result
    }
}
