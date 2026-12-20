use std::sync::Arc;

use relate_common::{Error, ErrorKind};

use crate::call::CallHandler;
use crate::connection::{Connection, Param, Params};
use crate::error::database_error;
use crate::proto::constants::*;
use crate::proto::describe::ColumnInfo;
use crate::proto::execute::{
    BatchOptions, ExecuteHandler, ExecuteRequest, ScrollRequest, StatementKind, execute_request,
};
use crate::row::Row;
use crate::statement;
use crate::types::{BindValue, Column};

const ROWS_PER_SCROLL: u32 = 1;
const FIRST_ROW: u32 = 1;

#[derive(Debug)]
pub struct ScrollableCursor<'c> {
    connection: &'c mut Connection,
    cursor_id: u32,
    columns: Arc<[ColumnInfo]>,
    public_columns: Arc<[Column]>,
    position: u64,
}

impl Connection {
    pub async fn query_scrollable<'c>(
        &'c mut self,
        sql: &str,
        params: &[Param<'_>],
    ) -> Result<ScrollableCursor<'c>, Error> {
        self.ensure_usable().await?;
        let parsed = statement::parse(sql);
        if parsed.kind != StatementKind::Query {
            return Err(
                Error::new(ErrorKind::Unsupported, "only queries can be scrollable")
                    .with_connection_usable(true)
                    .with_reached_server(false),
            );
        }
        let mut binds = self.encode_binds_for(&parsed, Params::Positional(params))?;
        self.resolve_object_binds(&mut binds).await?;
        self.is_cancel_conclusive = true;
        self.is_busy = true;
        let opened = self.open_scrollable(sql, &binds).await;
        self.is_busy = false;
        let (cursor_id, columns) = opened?;
        if columns.iter().any(ColumnInfo::needs_define) {
            self.queue_cursor_close(cursor_id);
            return Err(Error::new(
                ErrorKind::Unsupported,
                "scrollable cursors cannot fetch LOB, JSON or VECTOR columns; convert them in SQL",
            )
            .with_connection_usable(true));
        }
        let public_columns = columns.iter().map(ColumnInfo::to_column).collect();
        Ok(ScrollableCursor {
            connection: self,
            cursor_id,
            columns,
            public_columns,
            position: 0,
        })
    }

    async fn open_scrollable(
        &mut self,
        sql: &str,
        binds: &[BindValue],
    ) -> Result<(u32, Arc<[ColumnInfo]>), Error> {
        let cursors = self.take_cursor_closes();
        let request = ExecuteRequest {
            cursor_id: 0,
            sql: sql.as_bytes(),
            kind: StatementKind::Query,
            binds,
            prefetch_rows: 0,
            defines: None,
            cursors_to_close: &cursors,
            scroll: Some(ScrollRequest {
                orientation: FETCH_ORIENTATION_CURRENT,
                position: FIRST_ROW,
                is_operation: false,
            }),
            batch: BatchOptions::default(),
        };
        let body = execute_request(&self.caps, &mut self.sequence, &request);
        let (outcome, handler) = self
            .scroll_call(body, ExecuteHandler::for_query(None))
            .await?;
        let info = outcome.error.unwrap_or_default();
        if info.number != 0 && info.number != ERR_NO_DATA_FOUND {
            if info.cursor_id != 0 {
                self.queue_cursor_close(u32::from(info.cursor_id));
            }
            return Err(database_error(&info));
        }
        let columns = handler
            .described
            .ok_or_else(|| Error::protocol("server did not describe the scrollable query"))?;
        Ok((u32::from(info.cursor_id), columns))
    }

    async fn scroll_call(
        &mut self,
        body: crate::proto::buffer::Writer,
        handler: ExecuteHandler,
    ) -> Result<(crate::proto::response::Outcome, ExecuteHandler), Error> {
        match self
            .exchange(body, CallHandler::Execute(Box::new(handler)))
            .await?
        {
            (outcome, CallHandler::Execute(handler)) => Ok((outcome, *handler)),
            _ => Err(Error::protocol("call returned an unexpected handler")),
        }
    }
}

impl ScrollableCursor<'_> {
    pub fn columns(&self) -> &[Column] {
        &self.public_columns
    }

    pub fn position(&self) -> u64 {
        self.position
    }

    pub async fn first(&mut self) -> Result<Option<Row>, Error> {
        self.fetch(FETCH_ORIENTATION_FIRST, FIRST_ROW).await
    }

    pub async fn last(&mut self) -> Result<Option<Row>, Error> {
        self.fetch(FETCH_ORIENTATION_LAST, 0).await
    }

    pub async fn next(&mut self) -> Result<Option<Row>, Error> {
        let target = self.position.saturating_add(1);
        self.absolute(target).await
    }

    pub async fn prior(&mut self) -> Result<Option<Row>, Error> {
        if self.position <= 1 {
            self.position = 0;
            return Ok(None);
        }
        self.absolute(self.position - 1).await
    }

    pub async fn absolute(&mut self, row: u64) -> Result<Option<Row>, Error> {
        if row == 0 {
            self.position = 0;
            return Ok(None);
        }
        let row = u32::try_from(row).map_err(|_| {
            Error::new(ErrorKind::Other, "row number is out of range").with_connection_usable(true)
        })?;
        self.fetch(FETCH_ORIENTATION_ABSOLUTE, row).await
    }

    pub async fn relative(&mut self, offset: i64) -> Result<Option<Row>, Error> {
        let target = i64::try_from(self.position)
            .ok()
            .and_then(|position| position.checked_add(offset))
            .ok_or_else(|| {
                Error::new(ErrorKind::Other, "row number is out of range")
                    .with_connection_usable(true)
            })?;
        if target < 1 {
            self.position = 0;
            return Ok(None);
        }
        self.absolute(target as u64).await
    }

    async fn fetch(&mut self, orientation: u32, position: u32) -> Result<Option<Row>, Error> {
        let conn = &mut *self.connection;
        conn.ensure_usable().await?;
        let cursors = conn.take_cursor_closes();
        let request = ExecuteRequest {
            cursor_id: self.cursor_id,
            sql: &[],
            kind: StatementKind::Query,
            binds: &[],
            prefetch_rows: ROWS_PER_SCROLL,
            defines: None,
            cursors_to_close: &cursors,
            scroll: Some(ScrollRequest {
                orientation,
                position,
                is_operation: true,
            }),
            batch: BatchOptions::default(),
        };
        let body = execute_request(&conn.caps, &mut conn.sequence, &request);
        conn.is_cancel_conclusive = true;
        conn.is_busy = true;
        let result = conn
            .scroll_call(body, ExecuteHandler::for_query(Some(self.columns.clone())))
            .await;
        conn.is_busy = false;
        let (outcome, handler) = result?;
        let info = outcome.error.unwrap_or_default();
        if info.number != 0 && info.number != ERR_NO_DATA_FOUND {
            return Err(database_error(&info));
        }
        match handler.rows.into_iter().next() {
            Some(values) => {
                self.position = info.row_count;
                Ok(Some(Row::new(self.public_columns.clone(), values)))
            }
            None => {
                self.position = if orientation == FETCH_ORIENTATION_LAST {
                    0
                } else {
                    u64::from(position).max(self.position)
                };
                Ok(None)
            }
        }
    }
}

impl Drop for ScrollableCursor<'_> {
    fn drop(&mut self) {
        self.connection.queue_cursor_close(self.cursor_id);
    }
}
