use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::time::Duration;

use relate_common::{Error, ErrorKind};
use tracing::Instrument;

use crate::connection::Connection;
use crate::query::{Outcome, Params};
use crate::row::Row;

pub type CallFuture<'c, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'c>>;

#[derive(Debug, Clone, Copy)]
enum Shape {
    All,
    One,
    Optional,
    Affected,
}

pub struct Call<'c, 'p, T> {
    connection: &'c mut Connection,
    sql: &'p str,
    params: Params<'p>,
    timeout: Option<Duration>,
    shape: Shape,
    convert: fn(Outcome) -> Result<T, Error>,
}

impl<T> std::fmt::Debug for Call<'_, '_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Call")
            .field("shape", &self.shape)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<'c, 'p, T> Call<'c, 'p, T> {
    pub fn timeout(mut self, limit: Duration) -> Self {
        self.timeout = Some(limit);
        self
    }
}

impl<'c, 'p, T: Send + 'static> IntoFuture for Call<'c, 'p, T>
where
    'p: 'c,
{
    type Output = Result<T, Error>;
    type IntoFuture = CallFuture<'c, T>;

    fn into_future(self) -> Self::IntoFuture {
        let span = call_span(self.connection, self.sql);
        Box::pin(
            async move {
                let Call {
                    connection,
                    sql,
                    params,
                    timeout,
                    convert,
                    ..
                } = self;
                let limit = connection.call_timeout(timeout);
                let outcome = crate::call::timed!(connection, limit, connection.run(sql, params));
                let result = outcome.and_then(convert);
                record_outcome(&result);
                result
            }
            .instrument(span),
        )
    }
}

macro_rules! timed {
    ($connection:expr, $limit:expr, $operation:expr) => {{
        match $limit {
            None => $operation.await,
            Some(limit) => {
                let attempt = tokio::time::timeout(limit, $operation).await;
                match attempt {
                    Ok(result) => result,
                    Err(_) => Err($connection.timed_out(limit).await),
                }
            }
        }
    }};
}

pub(crate) use timed;

fn call_span(connection: &Connection, sql: &str) -> tracing::Span {
    let span = tracing::debug_span!(
        target: "relate::postgres",
        "relate.call",
        db.system = "postgresql",
        server.address = %connection.endpoint.host,
        server.port = connection.endpoint.port,
        db.namespace = connection.config.database.as_deref().unwrap_or_default(),
        db.operation.name = operation_name(sql),
        db.query.text = tracing::field::Empty,
        error.type = tracing::field::Empty,
    );
    if connection.config.log_statements {
        span.record("db.query.text", sql);
    }
    span
}

fn record_outcome<T>(result: &Result<T, Error>) {
    if let Err(error) = result {
        let span = tracing::Span::current();
        match error.code() {
            Some(code) => span.record("error.type", code),
            None => span.record("error.type", error.kind().as_str()),
        };
        tracing::debug!(target: "relate::postgres", error = %error, "call failed");
    }
}

pub(crate) fn operation_name(sql: &str) -> &str {
    let trimmed = sql.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    let end = trimmed
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(trimmed.len());
    trimmed.get(..end).unwrap_or_default()
}

fn all(outcome: Outcome) -> Result<Vec<Row>, Error> {
    Ok(outcome.rows)
}

fn one(outcome: Outcome) -> Result<Row, Error> {
    let count = outcome.rows.len();
    let mut rows = outcome.rows.into_iter();
    match (rows.next(), count) {
        (Some(row), 1) => Ok(row),
        (_, count) => Err(Error::new(
            ErrorKind::DataError,
            format!("query_one expected exactly one row but the query returned {count}"),
        )
        .with_connection_usable(true)),
    }
}

fn optional(outcome: Outcome) -> Result<Option<Row>, Error> {
    let count = outcome.rows.len();
    if count > 1 {
        return Err(Error::new(
            ErrorKind::DataError,
            format!("query_opt expected at most one row but the query returned {count}"),
        )
        .with_connection_usable(true));
    }
    Ok(outcome.rows.into_iter().next())
}

fn affected(outcome: Outcome) -> Result<u64, Error> {
    Ok(outcome.affected)
}

impl Connection {
    fn call<'c, 'p, T>(
        &'c mut self,
        sql: &'p str,
        params: Params<'p>,
        shape: Shape,
        convert: fn(Outcome) -> Result<T, Error>,
    ) -> Call<'c, 'p, T> {
        Call {
            connection: self,
            sql,
            params,
            timeout: None,
            shape,
            convert,
        }
    }

    pub fn query<'c, 'p>(&'c mut self, sql: &'p str, params: Params<'p>) -> Call<'c, 'p, Vec<Row>> {
        self.call(sql, params, Shape::All, all)
    }

    pub fn query_one<'c, 'p>(&'c mut self, sql: &'p str, params: Params<'p>) -> Call<'c, 'p, Row> {
        self.call(sql, params, Shape::One, one)
    }

    pub fn query_opt<'c, 'p>(
        &'c mut self,
        sql: &'p str,
        params: Params<'p>,
    ) -> Call<'c, 'p, Option<Row>> {
        self.call(sql, params, Shape::Optional, optional)
    }

    pub fn execute<'c, 'p>(&'c mut self, sql: &'p str, params: Params<'p>) -> Call<'c, 'p, u64> {
        self.call(sql, params, Shape::Affected, affected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_extractFirstKeyword_when_namingOperation() {
        assert_eq!(operation_name("  SELECT 1"), "SELECT");
        assert_eq!(operation_name("(select 1) union (select 2)"), "select");
        assert_eq!(
            operation_name("WITH x AS (SELECT 1) SELECT * FROM x"),
            "WITH"
        );
        assert_eq!(operation_name(""), "");
    }
}
