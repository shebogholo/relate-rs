use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;

use relate_common::{DatabaseError, Error};

use crate::call::CallFuture;
use crate::connection::{Connection, database_error, unexpected};
use crate::proto::backend::Message;
use crate::proto::frontend;
use crate::query::{ALL_ROWS, Params, UNNAMED, affected_rows};
use crate::row::Row;
use crate::statement::Statement;

#[derive(Debug, Default)]
pub struct QueryResult {
    pub rows: Vec<Row>,
    pub affected: u64,
}

pub struct Pipeline<'c, 'p> {
    connection: &'c mut Connection,
    items: Vec<(&'p str, Params<'p>)>,
    timeout: Option<Duration>,
}

impl std::fmt::Debug for Pipeline<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline")
            .field("statements", &self.items.len())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Connection {
    pub fn pipeline<'c, 'p>(&'c mut self) -> Pipeline<'c, 'p> {
        Pipeline {
            connection: self,
            items: Vec::new(),
            timeout: None,
        }
    }
}

impl<'c, 'p> Pipeline<'c, 'p> {
    pub fn add(mut self, sql: &'p str, params: Params<'p>) -> Self {
        self.items.push((sql, params));
        self
    }

    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }
}

impl<'c, 'p: 'c> IntoFuture for Pipeline<'c, 'p> {
    type Output = Result<Vec<QueryResult>, Error>;
    type IntoFuture = CallFuture<'c, Vec<QueryResult>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let Pipeline {
                connection,
                items,
                timeout,
            } = self;
            let limit = connection.call_timeout(timeout);
            crate::call::timed!(connection, limit, run_pipeline(connection, &items))
        })
    }
}

async fn run_pipeline(
    connection: &mut Connection,
    items: &[(&str, Params<'_>)],
) -> Result<Vec<QueryResult>, Error> {
    connection.prepare_for_call().await?;
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let statements = prepare_items(connection, items).await?;
    let mark = connection.write_buf.len();
    for (index, (statement, (_, params))) in statements.iter().zip(items).enumerate() {
        let encoded = connection
            .encode_bind(UNNAMED, statement, params)
            .and_then(|()| frontend::execute(&mut connection.write_buf, UNNAMED, ALL_ROWS));
        if let Err(error) = encoded {
            connection.write_buf.truncate(mark);
            return Err(error.with_context(format!("pipeline statement {index}")));
        }
    }
    connection.queue_evicted_closes()?;
    connection.begin_exchange();
    frontend::sync(&mut connection.write_buf);
    connection.pending_syncs += 1;
    connection.flush().await?;
    let result = collect_pipeline(connection, &statements).await;
    connection.end_exchange();
    result
}

async fn prepare_items(
    connection: &mut Connection,
    items: &[(&str, Params<'_>)],
) -> Result<Vec<Arc<Statement>>, Error> {
    let mut statements = Vec::with_capacity(items.len());
    for (sql, _) in items {
        let statement = if connection.statements.is_enabled() {
            connection.prepare_cached(sql).await?
        } else {
            let name = connection.next_statement_name();
            let prepared = connection.parse_and_describe(&name, sql).await;
            connection.statements.close_later(name);
            Arc::new(prepared?)
        };
        statements.push(statement);
    }
    Ok(statements)
}

async fn collect_pipeline(
    connection: &mut Connection,
    statements: &[Arc<Statement>],
) -> Result<Vec<QueryResult>, Error> {
    let mut results: Vec<QueryResult> = Vec::with_capacity(statements.len());
    let mut current = QueryResult::default();
    let mut first_error: Option<(usize, DatabaseError)> = None;
    while connection.pending_syncs > 0 {
        match connection.read_message().await? {
            Message::DataRow(data) if first_error.is_none() => {
                let columns = statements
                    .get(results.len())
                    .map(|statement| statement.shared_columns())
                    .ok_or_else(|| {
                        Error::protocol("pipeline returned more results than statements")
                    })?;
                match Row::new(columns, data) {
                    Ok(row) => current.rows.push(row),
                    Err(error) => return Err(connection.fail(error)),
                }
            }
            Message::CommandComplete(tag) => {
                current.affected = affected_rows(&tag);
                results.push(std::mem::take(&mut current));
            }
            Message::EmptyQueryResponse => results.push(std::mem::take(&mut current)),
            Message::ErrorResponse(error) if first_error.is_none() => {
                first_error = Some((results.len(), error))
            }
            Message::BindComplete
            | Message::CloseComplete
            | Message::DataRow(_)
            | Message::ErrorResponse(_)
            | Message::ReadyForQuery(_) => {}
            other => return Err(connection.fail(unexpected(&other))),
        }
    }
    match first_error {
        Some((index, mut error)) => {
            error.row_offset = Some(index as u64);
            Err(database_error(error).with_context(format!(
                "pipeline statement {index} failed; the whole pipeline ran as one transaction step and none of it took effect unless an outer transaction is still open"
            )))
        }
        None => Ok(results),
    }
}
