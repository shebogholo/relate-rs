use std::sync::Arc;

use relate_common::{DatabaseError, Error};

use crate::connection::{Connection, database_error, unexpected};
use crate::proto::backend::{FieldDescription, Message, TransactionStatus};
use crate::proto::frontend;
use crate::proto::sqlstate;
use crate::row::{Column, Row};
use crate::statement::Statement;
use crate::types::{ToSql, Type};

pub(crate) const UNNAMED: &str = "";
pub(crate) const ALL_ROWS: i32 = 0;

pub type Params<'p> = &'p [&'p (dyn ToSql + Sync)];

#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) rows: Vec<Row>,
    pub(crate) affected: u64,
}

impl Connection {
    pub async fn prepare(&mut self, sql: &str) -> Result<Arc<Statement>, Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.prepare_untimed(sql))
    }

    async fn prepare_untimed(&mut self, sql: &str) -> Result<Arc<Statement>, Error> {
        self.prepare_for_call().await?;
        self.prepare_cached(sql).await
    }

    pub(crate) async fn prepare_cached(&mut self, sql: &str) -> Result<Arc<Statement>, Error> {
        if let Some(statement) = self.statements.get(sql) {
            return Ok(statement);
        }
        let name = if self.statements.is_enabled() {
            self.next_statement_name()
        } else {
            UNNAMED.to_owned()
        };
        let statement = Arc::new(self.parse_and_describe(&name, sql).await?);
        if !name.is_empty() {
            self.statements.insert(sql.to_owned(), statement.clone());
        }
        Ok(statement)
    }

    pub(crate) async fn parse_and_describe(
        &mut self,
        name: &str,
        sql: &str,
    ) -> Result<Statement, Error> {
        self.begin_exchange();
        frontend::parse(&mut self.write_buf, name, sql, &[])?;
        frontend::describe(&mut self.write_buf, frontend::TARGET_STATEMENT, name)?;
        frontend::sync(&mut self.write_buf);
        self.pending_syncs += 1;
        self.flush().await?;
        let mut parameters = Vec::new();
        let mut fields: Vec<FieldDescription> = Vec::new();
        let mut first_error: Option<DatabaseError> = None;
        while self.pending_syncs > 0 {
            match self.read_message().await? {
                Message::ParameterDescription(oids) => {
                    parameters = oids.into_iter().map(Type::from_oid).collect()
                }
                Message::RowDescription(description) => fields = description,
                Message::ErrorResponse(error) if first_error.is_none() => first_error = Some(error),
                Message::ParseComplete
                | Message::CloseComplete
                | Message::NoData
                | Message::ErrorResponse(_)
                | Message::ReadyForQuery(_) => {}
                other => return Err(self.fail(unexpected(&other))),
            }
        }
        self.end_exchange();
        if let Some(error) = first_error {
            return Err(database_error(error));
        }
        let columns = fields
            .into_iter()
            .map(|field| {
                Column::new(
                    field.name,
                    Type::from_oid(field.type_oid),
                    field.table_oid,
                    field.column_id,
                )
            })
            .collect();
        Ok(Statement::new(name.to_owned(), parameters, columns))
    }

    pub(crate) fn encode_bind(
        &mut self,
        portal: &str,
        statement: &Statement,
        params: Params<'_>,
    ) -> Result<(), Error> {
        let expected = statement.parameters().len();
        if params.len() != expected {
            return Err(Error::encode(format!(
                "statement expects {expected} parameters but {} were given",
                params.len()
            )));
        }
        let mark = self.write_buf.len();
        let types = statement.parameters();
        let result = frontend::bind(
            &mut self.write_buf,
            portal,
            statement.name(),
            params.len(),
            |index, out| match (params.get(index), types.get(index)) {
                (Some(param), Some(ty)) => param
                    .to_sql(*ty, out)
                    .map_err(|error| error.with_context(format!("parameter ${}", index + 1))),
                _ => Err(Error::encode(format!(
                    "parameter ${} is missing",
                    index + 1
                ))),
            },
            statement.result_formats(),
        );
        if result.is_err() {
            self.write_buf.truncate(mark);
        }
        result
    }

    pub(crate) async fn run(&mut self, sql: &str, params: Params<'_>) -> Result<Outcome, Error> {
        self.is_cancel_conclusive = !can_commit_by_itself(sql);
        self.prepare_for_call().await?;
        let statement = self.prepare_cached(sql).await?;
        match self.execute_statement(&statement, params).await {
            Err(error) if self.is_stale_statement(&error) => {
                tracing::debug!(target: "relate::postgres", "cached statement was invalidated by the server; preparing it again");
                self.statements.remove(sql);
                let statement = self.prepare_cached(sql).await?;
                self.execute_statement(&statement, params).await
            }
            other => other,
        }
    }

    fn is_stale_statement(&self, error: &Error) -> bool {
        let Some(database) = error.as_database() else {
            return false;
        };
        let is_stale = database.code == sqlstate::INVALID_SQL_STATEMENT_NAME
            || (database.code == sqlstate::FEATURE_NOT_SUPPORTED
                && database
                    .message
                    .contains(sqlstate::CACHED_PLAN_CHANGED_MESSAGE));
        is_stale && self.transaction == TransactionStatus::Idle && self.statements.is_enabled()
    }

    pub(crate) async fn execute_statement(
        &mut self,
        statement: &Statement,
        params: Params<'_>,
    ) -> Result<Outcome, Error> {
        self.encode_bind(UNNAMED, statement, params)?;
        self.queue_evicted_closes()?;
        self.begin_exchange();
        frontend::execute(&mut self.write_buf, UNNAMED, ALL_ROWS)?;
        frontend::sync(&mut self.write_buf);
        self.pending_syncs += 1;
        self.flush().await?;
        let outcome = self.collect(statement).await;
        self.end_exchange();
        outcome
    }

    pub(crate) async fn collect(&mut self, statement: &Statement) -> Result<Outcome, Error> {
        let columns = statement.shared_columns();
        let mut outcome = Outcome::default();
        let mut first_error: Option<DatabaseError> = None;
        while self.pending_syncs > 0 {
            match self.read_message().await? {
                Message::DataRow(data) if first_error.is_none() => {
                    match Row::new(columns.clone(), data) {
                        Ok(row) => outcome.rows.push(row),
                        Err(error) => return Err(self.fail(error)),
                    }
                }
                Message::CommandComplete(tag) => outcome.affected = affected_rows(&tag),
                Message::ErrorResponse(error) if first_error.is_none() => first_error = Some(error),
                Message::BindComplete
                | Message::DataRow(_)
                | Message::EmptyQueryResponse
                | Message::CloseComplete
                | Message::ErrorResponse(_)
                | Message::ReadyForQuery(_) => {}
                other => return Err(self.fail(unexpected(&other))),
            }
        }
        match first_error {
            Some(error) => Err(database_error(error)),
            None => Ok(outcome),
        }
    }

    pub async fn batch_execute(&mut self, sql: &str) -> Result<(), Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.run_simple(sql)).map(|_| ())
    }

    pub async fn ping(&mut self) -> Result<(), Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.run_simple("")).map(|_| ())
    }

    pub(crate) async fn run_simple(&mut self, sql: &str) -> Result<Vec<String>, Error> {
        self.prepare_for_call().await?;
        self.simple_exchange(sql).await
    }
}

const SELF_COMMITTING_KEYWORDS: &[&str] = &["CALL", "DO", "COMMIT", "END", "PREPARE"];

fn can_commit_by_itself(sql: &str) -> bool {
    let keyword = crate::call::operation_name(sql);
    SELF_COMMITTING_KEYWORDS
        .iter()
        .any(|candidate| keyword.eq_ignore_ascii_case(candidate))
}

pub(crate) fn affected_rows(tag: &str) -> u64 {
    tag.rsplit(' ')
        .next()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_treatProceduresAsSelfCommitting_when_classifyingCancel() {
        assert!(can_commit_by_itself("CALL transfer(1, 2)"));
        assert!(can_commit_by_itself("  do $$ begin perform 1; end $$"));
        assert!(!can_commit_by_itself("UPDATE accounts SET balance = 0"));
        assert!(!can_commit_by_itself("SELECT pg_sleep(1)"));
    }

    #[test]
    fn should_parseCount_when_tagHasRowCount() {
        assert_eq!(affected_rows("INSERT 0 5"), 5);
        assert_eq!(affected_rows("UPDATE 12"), 12);
        assert_eq!(affected_rows("SELECT 3"), 3);
        assert_eq!(affected_rows("CREATE TABLE"), 0);
    }
}
