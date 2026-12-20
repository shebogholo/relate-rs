use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;

use relate_common::{DatabaseError, Error, ErrorKind};
use tracing::Instrument;

use crate::cache::CachedStatement;
use crate::call::CallHandler;
use crate::connection::{Connection, Param};
use crate::error::{database_error, kind_for};
use crate::proto::constants::*;
use crate::proto::execute::{
    BatchOptions, ExecuteHandler, ExecuteRequest, StatementKind, execute_request,
};
use crate::proto::response::{BatchError, ErrorInfo};
use crate::statement;
use crate::types::BindValue;

const BATCH_OPERATION: &str = "EXECUTE MANY";
const MAX_BATCH_ROWS: usize = 1_000_000;

#[derive(Debug, Clone, Default)]
pub struct BatchOutcome {
    pub row_counts: Vec<u64>,
    pub errors: Vec<BatchRowError>,
    pub returned: Vec<Vec<crate::row::Row>>,
}

impl BatchOutcome {
    pub fn total_rows(&self) -> u64 {
        self.row_counts.iter().sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRowError {
    pub offset: u64,
    pub error: DatabaseError,
}

impl BatchRowError {
    pub fn kind(&self) -> ErrorKind {
        let number = self
            .error
            .code
            .strip_prefix("ORA-")
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0);
        kind_for(number)
    }
}

#[must_use = "a batch does nothing until it is awaited"]
pub struct ExecuteMany<'a> {
    connection: &'a mut Connection,
    sql: &'a str,
    rows: &'a [&'a [Param<'a>]],
    has_batch_errors: bool,
    timeout: Option<Duration>,
}

impl std::fmt::Debug for ExecuteMany<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecuteMany")
            .field("rows", &self.rows.len())
            .field("has_batch_errors", &self.has_batch_errors)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<'a> ExecuteMany<'a> {
    pub fn batch_errors(mut self, is_enabled: bool) -> Self {
        self.has_batch_errors = is_enabled;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

impl<'a> IntoFuture for ExecuteMany<'a> {
    type Output = Result<BatchOutcome, Error>;
    type IntoFuture =
        std::pin::Pin<Box<dyn std::future::Future<Output = Self::Output> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            self.connection
                .run_many(self.sql, self.rows, self.has_batch_errors, self.timeout)
                .await
        })
    }
}

impl Connection {
    pub fn execute_many<'a>(
        &'a mut self,
        sql: &'a str,
        rows: &'a [&'a [Param<'a>]],
    ) -> ExecuteMany<'a> {
        ExecuteMany {
            connection: self,
            sql,
            rows,
            has_batch_errors: false,
            timeout: None,
        }
    }

    async fn run_many(
        &mut self,
        sql: &str,
        rows: &[&[Param<'_>]],
        has_batch_errors: bool,
        timeout: Option<Duration>,
    ) -> Result<BatchOutcome, Error> {
        self.ensure_usable().await?;
        let parsed = Arc::new(statement::parse(sql));
        check_batchable(&parsed, rows.len())?;
        if rows.is_empty() {
            return Ok(BatchOutcome::default());
        }
        let mut encoded = self.encode_rows(&parsed, rows)?;
        for row in &mut encoded {
            self.resolve_object_binds(row).await?;
        }
        self.is_cancel_conclusive = true;
        let metadata = unify_metadata(&encoded)?;
        let span = self.span(BATCH_OPERATION, Some(sql));
        let timeout = timeout.or(self.config.statement_timeout);
        let call = async {
            self.is_busy = true;
            let result = self
                .execute_batch(sql, parsed, &metadata, &encoded, has_batch_errors)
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

    fn encode_rows(
        &self,
        parsed: &statement::ParsedStatement,
        rows: &[&[Param<'_>]],
    ) -> Result<Vec<Vec<BindValue>>, Error> {
        let context = crate::types::EncodeContext {
            supports_boolean: self.caps.supports_boolean(),
        };
        rows.iter()
            .enumerate()
            .map(|(offset, row)| {
                if row.len() != parsed.bind_names.len() {
                    return Err(Error::encode(format!(
                        "row {offset} has {} values but the statement has {} bind placeholders",
                        row.len(),
                        parsed.bind_names.len()
                    ))
                    .with_reached_server(false));
                }
                row.iter().map(|value| value.to_sql(&context)).collect()
            })
            .collect()
    }

    async fn execute_batch(
        &mut self,
        sql: &str,
        parsed: Arc<statement::ParsedStatement>,
        metadata: &[BindValue],
        rows: &[Vec<BindValue>],
        has_batch_errors: bool,
    ) -> Result<BatchOutcome, Error> {
        let return_bind_start = parsed.return_bind_start.filter(|_| parsed.is_returning);
        let names: Vec<String> = return_bind_start
            .and_then(|start| parsed.bind_names.get(start..))
            .map(<[String]>::to_vec)
            .unwrap_or_default();
        let mut entry = self
            .cache
            .take(sql)
            .unwrap_or_else(|| CachedStatement::new(parsed));
        let cursors = self.take_cursor_closes();
        let request = ExecuteRequest {
            cursor_id: entry.cursor_id,
            sql: sql.as_bytes(),
            kind: StatementKind::Dml,
            binds: metadata,
            prefetch_rows: 0,
            defines: None,
            cursors_to_close: &cursors,
            scroll: None,
            batch: BatchOptions {
                rows: Some(rows),
                return_bind_start,
                has_batch_errors,
                has_row_counts: true,
            },
        };
        let body = execute_request(&self.caps, &mut self.sequence, &request);
        let mut handler = match return_bind_start {
            Some(start) => ExecuteHandler::for_returning(metadata.to_vec(), start),
            None => ExecuteHandler::for_statement(metadata.to_vec()),
        };
        handler.has_row_counts = true;
        self.in_flight_cursor = Some(entry.cursor_id);
        let (outcome, handler) = match self
            .exchange(body, CallHandler::Execute(Box::new(handler)))
            .await?
        {
            (outcome, CallHandler::Execute(handler)) => (outcome, *handler),
            _ => return Err(Error::protocol("call returned an unexpected handler")),
        };
        self.in_flight_cursor = None;
        let info = outcome.error.clone().unwrap_or_default();
        if info.cursor_id != 0 {
            entry.cursor_id = u32::from(info.cursor_id);
        }
        let returned = match return_bind_start {
            Some(start) => returned_per_row(metadata, start, &names, handler.returned, rows.len()),
            None => Ok(Vec::new()),
        };
        let result = returned.and_then(|returned| {
            batch_result(&info, handler.row_counts).map(|mut outcome| {
                outcome.returned = returned;
                outcome
            })
        });
        if result.is_err() && info.cursor_id != 0 && !crate::error::is_integrity_error(info.number)
        {
            self.cursors_to_close.extend(entry.forget_cursor());
        }
        if !self.is_closed {
            let evicted = self.cache.put(sql.to_owned(), entry);
            self.cursors_to_close.extend(evicted);
        }
        if let Err(error) = &result
            && !error.is_connection_usable()
        {
            self.mark_closed("server ended the session");
        }
        result
    }
}

fn check_batchable(parsed: &statement::ParsedStatement, row_count: usize) -> Result<(), Error> {
    let refuse = |message: &str| {
        Err(Error::new(ErrorKind::Unsupported, message.to_owned())
            .with_connection_usable(true)
            .with_reached_server(false))
    };
    if parsed.kind != StatementKind::Dml {
        return refuse("execute_many runs INSERT, UPDATE, DELETE and MERGE statements only");
    }
    if row_count > MAX_BATCH_ROWS {
        return Err(Error::encode(format!(
            "execute_many accepts at most {MAX_BATCH_ROWS} rows per call; split the batch"
        ))
        .with_reached_server(false));
    }
    Ok(())
}

fn unify_metadata(rows: &[Vec<BindValue>]) -> Result<Vec<BindValue>, Error> {
    let Some(first) = rows.first() else {
        return Ok(Vec::new());
    };
    (0..first.len())
        .map(|column| unify_column(rows, column))
        .collect()
}

fn unify_column(rows: &[Vec<BindValue>], column: usize) -> Result<BindValue, Error> {
    let values = rows.iter().filter_map(|row| row.get(column));
    let typed = values.clone().find(|value| value.data.is_some());
    let Some(template) = typed.or_else(|| rows.first().and_then(|row| row.get(column))) else {
        return Err(Error::encode(format!("bind {} is missing", column + 1)));
    };
    let mut unified = BindValue::new(template.ora_type, template.csfrm, 0, None);
    unified.object = template.object.as_ref().map(|object| {
        Box::new(crate::types::ObjectBind {
            value: None,
            ..(**object).clone()
        })
    });
    let type_of = |value: &BindValue| value.object.as_ref().map(|object| object.type_oid.clone());
    for (offset, value) in values.enumerate() {
        if value.data.is_some()
            && ((value.ora_type, value.csfrm) != (template.ora_type, template.csfrm)
                || type_of(value) != type_of(template))
        {
            return Err(Error::encode(format!(
                "row {offset} bind {} has a different type than earlier rows; use one Rust type per column",
                column + 1
            ))
            .with_reached_server(false));
        }
        unified.buffer_size = unified.buffer_size.max(value.buffer_size);
    }
    if unified.object.is_none() {
        unified.buffer_size = unified.buffer_size.max(1);
    }
    Ok(unified)
}

fn batch_result(info: &ErrorInfo, row_counts: Vec<u64>) -> Result<BatchOutcome, Error> {
    match info.number {
        0 => Ok(BatchOutcome {
            row_counts,
            errors: Vec::new(),
            returned: Vec::new(),
        }),
        ERR_ARRAY_DML_ERRORS => {
            let mut errors: Vec<BatchRowError> = info.batch_errors.iter().map(row_error).collect();
            errors.sort_by_key(|error| error.offset);
            Ok(BatchOutcome {
                row_counts,
                errors,
                returned: Vec::new(),
            })
        }
        _ => Err(database_error(info)),
    }
}

fn returned_per_row(
    metadata: &[BindValue],
    start: usize,
    names: &[String],
    executions: Vec<Vec<Vec<Option<bytes::Bytes>>>>,
    row_count: usize,
) -> Result<Vec<Vec<crate::row::Row>>, Error> {
    if executions.len() > row_count {
        return Err(Error::protocol(
            "server returned RETURNING values for more rows than were sent",
        )
        .with_outcome_unknown(true));
    }
    let mut rows: Vec<Vec<crate::row::Row>> = executions
        .into_iter()
        .map(|execution| crate::execute::returning_rows(metadata, start, names, execution))
        .collect::<Result<_, _>>()?;
    rows.resize_with(row_count, Vec::new);
    Ok(rows)
}

fn row_error(error: &BatchError) -> BatchRowError {
    let code = format!("ORA-{:05}", error.code);
    let message = error
        .message
        .strip_prefix(&code)
        .map(|rest| rest.trim_start_matches(':').trim_start().to_owned())
        .unwrap_or_else(|| error.message.clone());
    let mut database = DatabaseError::new(code, message);
    database.row_offset = Some(u64::from(error.offset));
    BatchRowError {
        offset: u64::from(error.offset),
        error: database,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: Option<&[u8]>, size: u32) -> BindValue {
        BindValue::new(ORA_TYPE_NUMBER, 0, size, value.map(<[u8]>::to_vec))
    }

    #[test]
    fn should_takeTypeFromFirstValue_when_earlierRowsAreNull() {
        let rows = vec![
            vec![BindValue::null_varchar()],
            vec![number(Some(&[0xc1, 0x02]), 22)],
        ];

        let unified = unify_metadata(&rows).unwrap();

        assert_eq!(unified[0].ora_type, ORA_TYPE_NUMBER);
        assert_eq!(unified[0].buffer_size, 22);
    }

    #[test]
    fn should_refuseBatch_when_columnTypesDiffer() {
        let rows = vec![
            vec![number(Some(&[0xc1, 0x02]), 22)],
            vec![BindValue::new(
                ORA_TYPE_VARCHAR,
                CS_FORM_IMPLICIT,
                4,
                Some(b"x".to_vec()),
            )],
        ];

        let error = unify_metadata(&rows).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Encode);
    }

    #[test]
    fn should_reportRowErrors_when_serverReturnsArrayDmlErrors() {
        let info = ErrorInfo {
            number: ERR_ARRAY_DML_ERRORS,
            batch_errors: vec![BatchError {
                code: 1,
                offset: 2,
                message: "ORA-00001: unique constraint violated".into(),
            }],
            ..ErrorInfo::default()
        };

        let outcome = batch_result(&info, vec![1, 1, 0]).unwrap();

        assert_eq!(outcome.errors[0].offset, 2);
        assert_eq!(outcome.errors[0].error.code, "ORA-00001");
        assert_eq!(outcome.errors[0].kind(), ErrorKind::UniqueViolation);
        assert_eq!(outcome.total_rows(), 2);
    }
}
