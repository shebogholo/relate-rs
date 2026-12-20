use std::sync::Arc;
use std::time::Duration;

use relate_common::{Error, ErrorKind};
use tracing::Instrument;

use crate::cache::CachedStatement;
use crate::call::CallHandler;
use crate::connection::{Connection, Params, StatementOutput};
use crate::error::{database_error, is_integrity_error};
use crate::proto::constants::*;
use crate::proto::describe::ColumnInfo;
use crate::proto::execute::{
    BatchOptions, ExecuteHandler, ExecuteRequest, StatementKind, execute_request,
};
use crate::proto::messages::fetch_request;
use crate::proto::response::ErrorInfo;
use crate::row::Row;
use crate::statement;
use crate::types::{BindValue, Column, EncodeContext, OutValues, RefCursor};

const MAX_ATTEMPTS: usize = 2;
const CURSOR_OPERATION: &str = "FETCH";
const LOCATOR_CACHE_PREFIX: &str = "\u{0}lob-locators\u{0}";
const CURSOR_STATEMENT: &str = "SELECT";

enum Step {
    Done(StatementOutput),
    Reparse,
    Failed(Error),
}

impl Connection {
    pub(crate) async fn run(
        &mut self,
        sql: &str,
        params: Params<'_>,
        timeout: Option<Duration>,
        is_lob_locator_mode: bool,
    ) -> Result<StatementOutput, Error> {
        self.ensure_usable().await?;
        self.is_lob_locator_mode = is_lob_locator_mode;
        let timeout = timeout.or(self.config.statement_timeout);
        let prefix = statement::parse(first_words(sql));
        self.is_cancel_conclusive =
            matches!(prefix.kind, StatementKind::Query | StatementKind::Dml);
        let keyword = prefix.keyword;
        let span = self.span(&keyword, Some(sql));
        let call = async {
            self.is_busy = true;
            let result = self.run_with_retry(sql, params).await;
            self.is_busy = false;
            result
        }
        .instrument(span.clone());
        let result = match timeout {
            None => call.await,
            Some(limit) => match tokio::time::timeout(limit, call).await {
                Ok(result) => result,
                Err(_) => Err(self.timed_out(limit).instrument(span.clone()).await),
            },
        };
        if let Err(error) = &result {
            span.in_scope(|| tracing::debug!(error.r#type = error.code().unwrap_or(error.kind().as_str()), %error, "oracle call failed"));
        }
        result
    }

    async fn run_with_retry(
        &mut self,
        sql: &str,
        params: Params<'_>,
    ) -> Result<StatementOutput, Error> {
        let key = self.cache_key(sql);
        let mut entry = self
            .cache
            .take(&key)
            .unwrap_or_else(|| CachedStatement::new(Arc::new(statement::parse(sql))));
        let mut binds = match self.encode_binds(&entry.parsed.bind_names, entry.parsed.kind, params)
        {
            Ok(binds) => binds,
            Err(error) => {
                self.store(&key, entry);
                return Err(error);
            }
        };
        if binds.iter().any(BindValue::needs_resolution) {
            let parsed = Arc::clone(&entry.parsed);
            self.store(&key, entry);
            self.resolve_object_binds(&mut binds).await?;
            entry = self
                .cache
                .take(&key)
                .unwrap_or_else(|| CachedStatement::new(parsed));
        }
        for attempt in 1..=MAX_ATTEMPTS {
            self.in_flight_cursor = Some(entry.cursor_id);
            let step = self.execute_once(sql, &mut entry, &binds).await?;
            self.in_flight_cursor = None;
            match step {
                Step::Done(output) => {
                    self.store(&key, entry);
                    return Ok(output);
                }
                Step::Reparse if attempt < MAX_ATTEMPTS => {
                    tracing::debug!(
                        "cursor invalidated by the server; parsing the statement again"
                    );
                    self.cursors_to_close.extend(entry.forget_cursor());
                }
                Step::Reparse => {
                    self.cursors_to_close.extend(entry.forget_cursor());
                    return Err(Error::new(
                        ErrorKind::Other,
                        "statement was invalidated twice in a row by the server",
                    )
                    .with_connection_usable(true));
                }
                Step::Failed(error) => {
                    self.store(&key, entry);
                    return Err(error);
                }
            }
        }
        Err(
            Error::new(ErrorKind::Other, "statement retry limit reached")
                .with_connection_usable(true),
        )
    }

    pub async fn fetch_cursor(&mut self, cursor: RefCursor) -> Result<Vec<Row>, Error> {
        self.ensure_usable().await?;
        self.claim_cursor(&cursor)?;
        self.is_cancel_conclusive = true;
        let span = self.span(CURSOR_OPERATION, None);
        let timeout = self.config.statement_timeout;
        let call = async {
            self.is_busy = true;
            let result = self.fetch_cursor_rows(&cursor).await;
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

    pub fn close_cursor(&mut self, cursor: RefCursor) -> Result<(), Error> {
        self.claim_cursor(&cursor)?;
        self.queue_cursor_close(cursor.cursor_id());
        Ok(())
    }

    async fn fetch_cursor_rows(&mut self, cursor: &RefCursor) -> Result<Vec<Row>, Error> {
        self.is_lob_locator_mode = false;
        let mut entry = CachedStatement::new(Arc::new(statement::parse(CURSOR_STATEMENT)));
        entry.cursor_id = cursor.cursor_id();
        entry.set_columns(cursor.column_info());
        self.in_flight_cursor = Some(entry.cursor_id);
        let step = if needs_define(&entry) {
            self.define_and_fetch(&mut entry).await?
        } else {
            let handler = ExecuteHandler::for_query(entry.columns.clone());
            self.fetch_rest(&mut entry, handler, true).await?
        };
        self.in_flight_cursor = None;
        self.queue_cursor_close(entry.cursor_id);
        match step {
            Step::Done(StatementOutput::Rows(rows)) => Ok(rows),
            Step::Failed(error) => Err(error),
            Step::Done(_) => Err(Error::protocol("cursor fetch returned no rows result")),
            Step::Reparse => Err(Error::new(
                ErrorKind::Other,
                "the server invalidated the REF CURSOR before it was fetched",
            )
            .with_connection_usable(true)),
        }
    }

    fn cache_key(&self, sql: &str) -> String {
        if self.is_lob_locator_mode {
            format!("{LOCATOR_CACHE_PREFIX}{sql}")
        } else {
            sql.to_owned()
        }
    }

    fn store(&mut self, sql: &str, entry: CachedStatement) {
        if self.is_closed {
            return;
        }
        if entry.parsed.kind == StatementKind::Ddl {
            let mut entry = entry;
            self.cursors_to_close.extend(entry.forget_cursor());
            return;
        }
        let evicted = self.cache.put(sql.to_owned(), entry);
        self.cursors_to_close.extend(evicted);
    }

    pub(crate) fn encode_binds_for(
        &self,
        parsed: &statement::ParsedStatement,
        params: Params<'_>,
    ) -> Result<Vec<BindValue>, Error> {
        self.encode_binds(&parsed.bind_names, parsed.kind, params)
    }

    fn encode_binds(
        &self,
        names: &[String],
        kind: StatementKind,
        params: Params<'_>,
    ) -> Result<Vec<BindValue>, Error> {
        let context = EncodeContext {
            supports_boolean: self.caps.supports_boolean(),
        };
        let bind_error = |message: String| Error::encode(message).with_reached_server(false);
        match params {
            Params::Positional(values) => {
                if values.len() != names.len() {
                    return Err(bind_error(format!(
                        "statement has {} bind placeholders but {} values were given{}",
                        names.len(),
                        values.len(),
                        if kind == StatementKind::Plsql {
                            ""
                        } else {
                            " (each placeholder occurrence needs a value)"
                        }
                    )));
                }
                values.iter().map(|value| value.to_sql(&context)).collect()
            }
            Params::Named(pairs) => {
                for (name, _) in pairs {
                    if !names.iter().any(|bind| name_matches(name, bind)) {
                        return Err(bind_error(format!(
                            "statement has no bind placeholder named {name:?}"
                        )));
                    }
                }
                names
                    .iter()
                    .map(|bind| {
                        pairs
                            .iter()
                            .find(|(name, _)| name_matches(name, bind))
                            .ok_or_else(|| {
                                bind_error(format!(
                                    "no value was given for bind placeholder :{bind}"
                                ))
                            })
                            .and_then(|(_, value)| value.to_sql(&context))
                    })
                    .collect()
            }
        }
    }

    async fn execute_once(
        &mut self,
        sql: &str,
        entry: &mut CachedStatement,
        binds: &[BindValue],
    ) -> Result<Step, Error> {
        let kind = entry.parsed.kind;
        let is_query = kind == StatementKind::Query;
        let return_bind_start = entry
            .parsed
            .return_bind_start
            .filter(|_| entry.parsed.is_returning);
        let cursors = self.take_cursor_closes();
        let request = ExecuteRequest {
            cursor_id: entry.cursor_id,
            sql: sql.as_bytes(),
            kind,
            binds,
            prefetch_rows: if is_query {
                self.config.prefetch_rows
            } else {
                0
            },
            defines: None,
            cursors_to_close: &cursors,
            scroll: None,
            batch: BatchOptions {
                return_bind_start,
                ..BatchOptions::default()
            },
        };
        let body = execute_request(&self.caps, &mut self.sequence, &request);
        let handler = match (is_query, return_bind_start) {
            (true, _) => ExecuteHandler::for_query(entry.columns.clone()),
            (false, Some(start)) => ExecuteHandler::for_returning(binds.to_vec(), start),
            (false, None) => ExecuteHandler::for_statement(binds.to_vec()),
        };
        let (outcome, mut handler) = self.execute_call(body, handler).await?;
        let info = outcome.error.clone().unwrap_or_default();
        if info.cursor_id != 0 {
            entry.cursor_id = u32::from(info.cursor_id);
        }
        if let Some(columns) = handler.described.take() {
            let columns = keep_defines(entry, columns, self.is_lob_locator_mode);
            entry.set_columns(columns);
        }
        if let Some(step) = self.failure_step(entry, &info, is_query) {
            return Ok(step);
        }
        if kind == StatementKind::Plsql {
            let implicit_results = std::mem::take(&mut handler.implicit_results)
                .into_iter()
                .map(|result| {
                    let cursor_id = u32::from(result.cursor_id);
                    RefCursor::new(
                        cursor_id,
                        result.columns,
                        self.issue_cursor_stamp(cursor_id),
                    )
                })
                .collect();
            for (bind, value) in binds.iter().zip(handler.out_values.iter_mut()) {
                if bind.ora_type == ORA_TYPE_CURSOR
                    && let Some(raw) = value
                {
                    *raw = self.stamp_cursor_value(raw)?;
                }
            }
            let values = OutValues::new(
                binds,
                handler.bind_directions.as_deref(),
                std::mem::take(&mut handler.out_values),
            )
            .with_implicit_results(implicit_results);
            return Ok(Step::Done(StatementOutput::Out(values)));
        }
        if let Some(start) = return_bind_start {
            let names = entry.parsed.bind_names.get(start..).unwrap_or_default();
            let execution = handler.returned.into_iter().next().unwrap_or_default();
            return returning_rows(binds, start, names, execution)
                .map(|rows| Step::Done(StatementOutput::Rows(rows)));
        }
        if !is_query {
            return Ok(Step::Done(StatementOutput::Count(info.row_count)));
        }
        if needs_define(entry) {
            return self.define_and_fetch(entry).await;
        }
        let has_more = info.number != ERR_NO_DATA_FOUND;
        self.fetch_rest(entry, handler, has_more).await
    }

    async fn execute_call(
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

    fn failure_step(
        &mut self,
        entry: &mut CachedStatement,
        info: &ErrorInfo,
        is_query: bool,
    ) -> Option<Step> {
        let number = info.number;
        if number == 0 || (is_query && number == ERR_NO_DATA_FOUND) {
            return None;
        }
        let is_plsql = entry.parsed.kind == StatementKind::Plsql;
        let is_reparse = (!is_plsql
            && matches!(
                number,
                ERR_CURSOR_NOT_PARSED | ERR_PACKAGE_STATE_DISCARDED | ERR_INVALID_CURSOR
            ))
            || (is_query
                && matches!(
                    number,
                    ERR_VAR_NOT_IN_SELECT_LIST | ERR_INCONSISTENT_DATA_TYPES
                ));
        if is_reparse {
            return Some(Step::Reparse);
        }
        if info.cursor_id != 0 && !is_integrity_error(number) {
            self.cursors_to_close.extend(entry.forget_cursor());
        }
        let error = database_error(info);
        if !error.is_connection_usable() {
            self.mark_closed("server ended the session");
        }
        Some(Step::Failed(error))
    }

    async fn define_and_fetch(&mut self, entry: &mut CachedStatement) -> Result<Step, Error> {
        let Some(columns) = entry.columns.clone() else {
            return Err(Error::protocol(
                "query needs a define step but the server did not describe it",
            ));
        };
        let defined: Arc<[ColumnInfo]> = if self.is_lob_locator_mode {
            columns.clone()
        } else {
            columns
                .iter()
                .cloned()
                .map(ColumnInfo::defined_for_inline_fetch)
                .collect()
        };
        let cursors = self.take_cursor_closes();
        let request = ExecuteRequest {
            cursor_id: entry.cursor_id,
            sql: &[],
            kind: StatementKind::Query,
            binds: &[],
            prefetch_rows: self.config.prefetch_rows,
            defines: Some(&defined),
            cursors_to_close: &cursors,
            scroll: None,
            batch: BatchOptions::default(),
        };
        let body = execute_request(&self.caps, &mut self.sequence, &request);
        let (outcome, mut handler) = self
            .execute_call(body, ExecuteHandler::for_query(Some(defined.clone())))
            .await?;
        let info = outcome.error.clone().unwrap_or_default();
        if let Some(step) = self.failure_step(entry, &info, true) {
            return Ok(step);
        }
        entry.set_columns(defined);
        entry.is_defined = true;
        handler.saw_lob_locator = false;
        let has_more = info.number != ERR_NO_DATA_FOUND;
        self.fetch_rest(entry, handler, has_more).await
    }

    async fn fetch_rest(
        &mut self,
        entry: &mut CachedStatement,
        mut handler: ExecuteHandler,
        mut has_more: bool,
    ) -> Result<Step, Error> {
        while has_more {
            let before = handler.rows.len();
            let cursors = self.take_cursor_closes();
            let body = fetch_request(
                &self.caps,
                &mut self.sequence,
                entry.cursor_id,
                self.config.array_size,
                &cursors,
            );
            let (outcome, returned) = self.execute_call(body, handler).await?;
            handler = returned;
            let info = outcome.error.clone().unwrap_or_default();
            if let Some(step) = self.failure_step(entry, &info, true) {
                return Ok(step);
            }
            has_more = info.number != ERR_NO_DATA_FOUND && handler.rows.len() > before;
        }
        if let Some(column) = handler.truncated_column.take() {
            return Ok(Step::Failed(
                Error::decode(format!(
                    "server truncated the value of column {column}; it was not returned"
                ))
                .with_connection_usable(true),
            ));
        }
        if handler.saw_lob_locator && !self.is_lob_locator_mode {
            return Err(Error::protocol(
                "server returned LOB locators for a query that was defined for inline LOB data",
            ));
        }
        let columns = public_columns(entry, &handler);
        let cursor_columns: Vec<usize> = columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.oracle_type() == crate::types::OracleType::Cursor)
            .map(|(index, _)| index)
            .collect();
        for row in &mut handler.rows {
            for index in &cursor_columns {
                if let Some(Some(raw)) = row.get_mut(*index) {
                    *raw = self.stamp_cursor_value(raw)?;
                }
            }
        }
        let rows = handler
            .rows
            .into_iter()
            .map(|values| Row::new(columns.clone(), values))
            .collect();
        Ok(Step::Done(StatementOutput::Rows(rows)))
    }
}

pub(crate) fn returning_rows(
    binds: &[BindValue],
    start: usize,
    names: &[String],
    returned: Vec<Vec<Option<bytes::Bytes>>>,
) -> Result<Vec<Row>, Error> {
    let columns: Arc<[Column]> = binds
        .iter()
        .skip(start)
        .zip(names)
        .map(|(bind, name)| Column::for_bind(name, bind))
        .collect();
    let row_count = returned.first().map_or(0, Vec::len);
    if returned.iter().any(|values| values.len() != row_count) {
        return Err(Error::protocol(
            "server returned different row counts for the RETURNING binds",
        )
        .with_outcome_unknown(true));
    }
    let mut columns_of_values: Vec<std::vec::IntoIter<Option<bytes::Bytes>>> =
        returned.into_iter().map(Vec::into_iter).collect();
    let rows = (0..row_count)
        .map(|_| {
            let values = columns_of_values
                .iter_mut()
                .map(|values| values.next().flatten())
                .collect();
            Row::new(columns.clone(), values)
        })
        .collect();
    Ok(rows)
}

fn needs_define(entry: &CachedStatement) -> bool {
    !entry.is_defined
        && entry
            .columns
            .as_ref()
            .is_some_and(|columns| columns.iter().any(ColumnInfo::needs_define))
}

fn keep_defines(
    entry: &CachedStatement,
    described: Arc<[ColumnInfo]>,
    is_lob_locator_mode: bool,
) -> Arc<[ColumnInfo]> {
    if !entry.is_defined || is_lob_locator_mode {
        return described;
    }
    described
        .iter()
        .cloned()
        .map(ColumnInfo::defined_for_inline_fetch)
        .collect()
}

fn public_columns(entry: &CachedStatement, handler: &ExecuteHandler) -> Arc<[Column]> {
    if let Some(columns) = &entry.public_columns {
        return columns.clone();
    }
    handler
        .columns
        .as_ref()
        .map(|columns| columns.iter().map(ColumnInfo::to_column).collect())
        .unwrap_or_else(|| Arc::from(Vec::new()))
}

fn name_matches(given: &str, bind: &str) -> bool {
    let given = given.strip_prefix(':').unwrap_or(given);
    given == bind || given.eq_ignore_ascii_case(bind)
}

fn first_words(sql: &str) -> &str {
    const KEYWORD_SCAN_LIMIT: usize = 256;
    let end = sql
        .char_indices()
        .nth(KEYWORD_SCAN_LIMIT)
        .map_or(sql.len(), |(index, _)| index);
    sql.get(..end).unwrap_or(sql)
}
