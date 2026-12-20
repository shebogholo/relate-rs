use std::future::{Future, IntoFuture};
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::BytesMut;
use relate_common::{ConnectionState, Error, ErrorKind};
use tracing::Instrument;

use crate::cache::StatementCache;
use crate::call::{CallHandler, InFlight};
use crate::config::{Address, Config};
use crate::error::database_error;
use crate::proto::capabilities::Capabilities;
use crate::proto::constants::*;
use crate::proto::messages::{Sequence, simple_call};
use crate::proto::response::Outcome;
use crate::row::Row;
use crate::transport::Transport;
use crate::types::{OutValues, ToSql};

pub type Param<'a> = &'a (dyn ToSql + Sync);
pub type NamedParam<'a> = (&'a str, &'a (dyn ToSql + Sync));
type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Params<'a> {
    Positional(&'a [Param<'a>]),
    Named(&'a [NamedParam<'a>]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AbandonOutcome {
    NotSent,
    Cancelled,
    Unknown,
}

#[derive(Debug)]
pub(crate) enum StatementOutput {
    Rows(Vec<Row>),
    Count(u64),
    Out(OutValues),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerVersion {
    pub major: u8,
    pub minor: u8,
    pub update: u8,
    pub release: u8,
    pub patch: u8,
}

#[derive(Debug)]
pub struct Connection {
    pub(crate) transport: Transport,
    pub(crate) caps: Capabilities,
    pub(crate) sequence: Sequence,
    pub(crate) config: Arc<Config>,
    pub(crate) address: Address,
    pub(crate) cache: StatementCache,
    pub(crate) cursors_to_close: Vec<u32>,
    pub(crate) is_busy: bool,
    pub(crate) is_awaiting_response: bool,
    pub(crate) is_closed: bool,
    pub(crate) is_in_transaction: bool,
    pub(crate) needs_rollback: bool,
    pub(crate) in_flight_cursor: Option<u32>,
    pub(crate) is_lob_locator_mode: bool,
    pub(crate) connection_id: u64,
    pub(crate) is_cancel_conclusive: bool,
    pub(crate) must_close: bool,
    pub(crate) object_types: crate::types::TypeCatalog,
    pub(crate) object_type_ids: std::collections::HashMap<String, crate::object::TypeIdentity>,
    pub(crate) object_type_names: std::collections::HashMap<Vec<u8>, String>,
    pub(crate) session_generation: u64,
    pub(crate) next_cursor_token: u64,
    pub(crate) live_cursors: std::collections::HashMap<u32, u64>,
    pub(crate) unconfirmed_closes: Vec<u32>,
    pub(crate) abandon_outcome: AbandonOutcome,
    pub(crate) in_flight: Option<InFlight>,
    pub(crate) pending: BytesMut,
    pub(crate) is_resetting: bool,
    pub(crate) is_after_reset: bool,
    pub(crate) is_break_sent: bool,
    pub(crate) is_urgent_break: bool,
    pub(crate) has_reset_since_break: bool,
    pub(crate) server_version: Option<ServerVersion>,
    pub(crate) session_id: Option<u32>,
    pub(crate) serial_num: Option<u16>,
}

impl Connection {
    pub fn state(&self) -> ConnectionState {
        if self.is_closed {
            ConnectionState::Closed
        } else if self.is_busy || self.needs_rollback {
            ConnectionState::NeedsRecovery
        } else {
            ConnectionState::Ready
        }
    }

    pub fn is_in_transaction(&self) -> bool {
        self.is_in_transaction || self.needs_rollback
    }

    pub fn server_version(&self) -> Option<ServerVersion> {
        self.server_version
    }

    pub fn session_id(&self) -> Option<(u32, u16)> {
        Some((self.session_id?, self.serial_num.unwrap_or_default()))
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn query<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Vec<Row>> {
        Statement::new(self, sql, Params::Positional(params))
    }

    pub fn query_named<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [NamedParam<'a>],
    ) -> Statement<'a, Vec<Row>> {
        Statement::new(self, sql, Params::Named(params))
    }

    pub fn query_one<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Row> {
        Statement::new(self, sql, Params::Positional(params))
    }

    pub fn query_opt<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Option<Row>> {
        Statement::new(self, sql, Params::Positional(params))
    }

    pub fn execute<'a>(&'a mut self, sql: &'a str, params: &'a [Param<'a>]) -> Statement<'a, u64> {
        Statement::new(self, sql, Params::Positional(params))
    }

    pub fn execute_named<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [NamedParam<'a>],
    ) -> Statement<'a, u64> {
        Statement::new(self, sql, Params::Named(params))
    }

    pub fn call<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, OutValues> {
        Statement::new(self, sql, Params::Positional(params))
    }

    pub fn call_named<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [NamedParam<'a>],
    ) -> Statement<'a, OutValues> {
        Statement::new(self, sql, Params::Named(params))
    }

    pub async fn begin(&mut self) -> Result<Transaction<'_>, Error> {
        self.ensure_usable().await?;
        if self.is_in_transaction {
            return Err(Error::new(
                ErrorKind::Other,
                "the connection already has uncommitted work: commit or roll it back before starting a transaction",
            )
            .with_connection_usable(true));
        }
        Ok(Transaction {
            connection: self,
            is_finished: false,
        })
    }

    pub async fn commit(&mut self) -> Result<(), Error> {
        self.simple_operation(FUNC_COMMIT, "commit").await
    }

    pub async fn rollback(&mut self) -> Result<(), Error> {
        self.simple_operation(FUNC_ROLLBACK, "rollback").await
    }

    pub async fn ping(&mut self) -> Result<(), Error> {
        self.simple_operation(FUNC_PING, "ping").await
    }

    pub async fn close(mut self) {
        if self.is_closed {
            return;
        }
        let deadline = self.config.recovery_timeout;
        let rollback = async {
            self.recover().await?;
            self.is_busy = true;
            let result = self.simple_call(FUNC_ROLLBACK).await;
            self.is_busy = false;
            result
        };
        let is_rolled_back = match tokio::time::timeout(deadline, rollback).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                tracing::debug!(%error, "rollback before logoff failed; dropping the socket so the server rolls back");
                false
            }
            Err(_) => {
                tracing::debug!(
                    "rollback before logoff timed out; dropping the socket so the server rolls back"
                );
                false
            }
        };
        if is_rolled_back && !self.is_closed {
            let logoff = async {
                self.is_busy = true;
                let result = self.simple_call(FUNC_LOGOFF).await;
                self.is_busy = false;
                result
            };
            match tokio::time::timeout(deadline, logoff).await {
                Ok(Ok(())) => tracing::debug!("oracle session logged off"),
                Ok(Err(error)) => {
                    tracing::debug!(%error, "oracle logoff failed; closing the socket")
                }
                Err(_) => tracing::debug!("oracle logoff timed out; closing the socket"),
            }
        }
        self.mark_closed("closed by the application");
        self.transport.shutdown().await;
    }

    pub async fn recover(&mut self) -> Result<(), Error> {
        if self.is_closed {
            return Err(closed_error());
        }
        let deadline = self.config.recovery_timeout;
        if self.is_busy {
            tracing::debug!(state = "recovering", "oracle connection recovery started");
            match tokio::time::timeout(deadline, self.abandon_call()).await {
                Ok(Ok(())) => {
                    self.is_busy = false;
                    tracing::debug!(state = "ready", "oracle connection recovered");
                }
                Ok(Err(error)) => {
                    self.mark_closed("recovery failed");
                    return Err(
                        error.with_context("connection could not be recovered and was closed")
                    );
                }
                Err(_) => {
                    self.mark_closed("recovery timed out");
                    return Err(Error::new(
                        ErrorKind::ConnectionLost,
                        format!(
                            "connection recovery did not finish within {deadline:?}; the connection was closed"
                        ),
                    ));
                }
            }
        }
        if self.needs_rollback {
            self.is_busy = true;
            let result = match tokio::time::timeout(deadline, self.simple_call(FUNC_ROLLBACK)).await
            {
                Ok(result) => result,
                Err(_) => Err(Error::new(
                    ErrorKind::Timeout,
                    "rollback of an abandoned transaction timed out",
                )),
            };
            match result {
                Ok(()) => {
                    self.is_busy = false;
                    self.needs_rollback = false;
                }
                Err(error) => {
                    self.mark_closed("rollback of abandoned transaction failed");
                    return Err(error.with_context(
                        "rollback of an abandoned transaction failed; the connection was closed",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn ensure_usable(&mut self) -> Result<(), Error> {
        if self.is_closed {
            return Err(closed_error());
        }
        if self.is_busy || self.needs_rollback {
            self.recover().await?;
        }
        Ok(())
    }

    async fn simple_operation(&mut self, function: u8, name: &'static str) -> Result<(), Error> {
        self.ensure_usable().await?;
        self.is_cancel_conclusive = false;
        let span = self.span(name, None);
        let timeout = self.config.statement_timeout;
        let call = async {
            self.is_busy = true;
            let result = self.simple_call(function).await;
            self.is_busy = false;
            result
        }
        .instrument(span);
        let result = match timeout {
            None => call.await,
            Some(limit) => match tokio::time::timeout(limit, call).await {
                Ok(result) => result,
                Err(_) => Err(self.timed_out(limit).await),
            },
        };
        if result.is_ok() && matches!(function, FUNC_COMMIT | FUNC_ROLLBACK) {
            self.is_in_transaction = false;
        }
        result
    }

    pub(crate) async fn simple_call(&mut self, function: u8) -> Result<(), Error> {
        let cursors = self.take_cursor_closes();
        let body = simple_call(&self.caps, &mut self.sequence, function, &cursors);
        let (outcome, _) = self.exchange(body, CallHandler::Plain).await?;
        self.check_server_error(&outcome)
    }

    pub(crate) fn check_server_error(&mut self, outcome: &Outcome) -> Result<(), Error> {
        match &outcome.error {
            Some(info) if info.number != 0 => {
                let error = database_error(info);
                if !error.is_connection_usable() {
                    self.mark_closed("server ended the session");
                }
                Err(error)
            }
            _ => Ok(()),
        }
    }

    pub(crate) async fn timed_out(&mut self, limit: Duration) -> Error {
        self.abandon_outcome = AbandonOutcome::Unknown;
        let recovered = self.recover().await;
        let outcome = if recovered.is_ok() {
            self.abandon_outcome
        } else {
            AbandonOutcome::Unknown
        };
        let message = match outcome {
            AbandonOutcome::NotSent => {
                format!("call did not finish within {limit:?}; it was never sent to the server")
            }
            AbandonOutcome::Cancelled => format!(
                "call did not finish within {limit:?}; the server confirmed it was cancelled"
            ),
            AbandonOutcome::Unknown => format!(
                "call did not finish within {limit:?}; its outcome is unknown (it may have completed, including a commit)"
            ),
        };
        let error = Error::new(ErrorKind::Timeout, message)
            .with_outcome_unknown(outcome == AbandonOutcome::Unknown)
            .with_reached_server(outcome != AbandonOutcome::NotSent);
        match recovered {
            Ok(()) => error.with_connection_usable(true),
            Err(cause) => error.with_source(cause).with_connection_usable(false),
        }
    }

    pub(crate) fn take_cursor_closes(&mut self) -> Vec<u32> {
        let closes = std::mem::take(&mut self.cursors_to_close);
        self.unconfirmed_closes.clone_from(&closes);
        closes
    }

    pub(crate) fn span(&self, operation: &str, sql: Option<&str>) -> tracing::Span {
        let span = tracing::info_span!(
            "oracle",
            db.system = "oracle",
            server.address = %self.address.host,
            server.port = self.address.port,
            db.namespace = self.config.service_name.as_deref().unwrap_or_default(),
            db.operation.name = operation,
            db.query.text = tracing::field::Empty,
        );
        if self.config.log_statements
            && let Some(sql) = sql
        {
            span.record("db.query.text", sql);
        }
        span
    }

    pub(crate) fn mark_closed(&mut self, reason: &str) {
        if !self.is_closed {
            tracing::debug!(state = "closed", reason, "oracle connection closed");
        }
        self.is_closed = true;
        self.is_busy = false;
    }

    pub(crate) fn absorb(&mut self, outcome: &Outcome) {
        if let Some(status) = outcome.call_status {
            self.is_in_transaction = status & EOCS_FLAGS_TXN_IN_PROGRESS != 0;
        }
        if let Some(session_id) = outcome.session.session_id {
            self.session_id = Some(session_id);
            self.serial_num = outcome.session.serial_num;
        }
        if let Some(warning) = &outcome.warning {
            tracing::debug!(code = warning.number, message = %warning.message, "oracle warning");
        }
    }
}

fn closed_error() -> Error {
    Error::new(ErrorKind::ConnectionLost, "the connection is closed").with_reached_server(false)
}

pub trait FromOutput: sealed::Output {}

impl<T: sealed::Output> FromOutput for T {}

pub(crate) mod sealed {
    use super::{Error, ErrorKind, OutValues, Row};

    pub trait Output: Sized + Send {
        fn from_rows(rows: Vec<Row>) -> Result<Self, Error>;

        fn from_count(count: u64) -> Result<Self, Error>;

        fn from_out(_values: OutValues) -> Result<Self, Error> {
            Self::from_count(0)
        }
    }

    impl Output for OutValues {
        fn from_rows(_rows: Vec<Row>) -> Result<Self, Error> {
            Ok(OutValues::default())
        }

        fn from_count(_count: u64) -> Result<Self, Error> {
            Ok(OutValues::default())
        }

        fn from_out(values: OutValues) -> Result<Self, Error> {
            Ok(values)
        }
    }

    impl Output for Vec<Row> {
        fn from_rows(rows: Vec<Row>) -> Result<Self, Error> {
            Ok(rows)
        }

        fn from_count(_count: u64) -> Result<Self, Error> {
            Ok(Vec::new())
        }
    }

    impl Output for Option<Row> {
        fn from_rows(mut rows: Vec<Row>) -> Result<Self, Error> {
            match rows.len() {
                0 | 1 => Ok(rows.pop()),
                count => Err(Error::new(
                    ErrorKind::Other,
                    format!("query returned {count} rows, expected at most one"),
                )
                .with_connection_usable(true)),
            }
        }

        fn from_count(_count: u64) -> Result<Self, Error> {
            Ok(None)
        }
    }

    impl Output for Row {
        fn from_rows(rows: Vec<Row>) -> Result<Self, Error> {
            Option::<Row>::from_rows(rows)?.ok_or_else(|| {
                Error::new(
                    ErrorKind::Other,
                    "query returned no rows, expected exactly one",
                )
                .with_connection_usable(true)
            })
        }

        fn from_count(count: u64) -> Result<Self, Error> {
            Self::from_rows(Vec::with_capacity(count.min(1) as usize))
        }
    }

    impl Output for u64 {
        fn from_rows(rows: Vec<Row>) -> Result<Self, Error> {
            Ok(rows.len() as u64)
        }

        fn from_count(count: u64) -> Result<Self, Error> {
            Ok(count)
        }
    }
}

#[must_use = "a statement does nothing until it is awaited"]
pub struct Statement<'a, T> {
    connection: &'a mut Connection,
    sql: &'a str,
    params: Params<'a>,
    timeout: Option<Duration>,
    is_lob_locator_mode: bool,
    output: PhantomData<fn() -> T>,
}

impl<T> std::fmt::Debug for Statement<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Statement")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl<'a, T> Statement<'a, T> {
    fn new(connection: &'a mut Connection, sql: &'a str, params: Params<'a>) -> Self {
        Self {
            connection,
            sql,
            params,
            timeout: None,
            is_lob_locator_mode: false,
            output: PhantomData,
        }
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn lob_locators(mut self) -> Self {
        self.is_lob_locator_mode = true;
        self
    }
}

impl<'a, T: FromOutput + 'a> IntoFuture for Statement<'a, T> {
    type Output = Result<T, Error>;
    type IntoFuture = BoxFuture<'a, Result<T, Error>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            match self
                .connection
                .run(
                    self.sql,
                    self.params,
                    self.timeout,
                    self.is_lob_locator_mode,
                )
                .await?
            {
                StatementOutput::Rows(rows) => T::from_rows(rows),
                StatementOutput::Count(count) => T::from_count(count),
                StatementOutput::Out(values) => T::from_out(values),
            }
        })
    }
}

#[derive(Debug)]
pub struct Transaction<'c> {
    connection: &'c mut Connection,
    is_finished: bool,
}

impl Transaction<'_> {
    pub fn query<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Vec<Row>> {
        self.connection.query(sql, params)
    }

    pub fn query_named<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [NamedParam<'a>],
    ) -> Statement<'a, Vec<Row>> {
        self.connection.query_named(sql, params)
    }

    pub fn query_one<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Row> {
        self.connection.query_one(sql, params)
    }

    pub fn query_opt<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, Option<Row>> {
        self.connection.query_opt(sql, params)
    }

    pub fn execute<'a>(&'a mut self, sql: &'a str, params: &'a [Param<'a>]) -> Statement<'a, u64> {
        self.connection.execute(sql, params)
    }

    pub fn call<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Param<'a>],
    ) -> Statement<'a, OutValues> {
        self.connection.call(sql, params)
    }

    pub fn execute_named<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [NamedParam<'a>],
    ) -> Statement<'a, u64> {
        self.connection.execute_named(sql, params)
    }

    pub async fn commit(mut self) -> Result<(), Error> {
        let result = self.connection.commit().await;
        self.is_finished = result.is_ok();
        result
    }

    pub async fn rollback(mut self) -> Result<(), Error> {
        let result = self.connection.rollback().await;
        self.is_finished = result.is_ok();
        result
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.is_finished && !self.connection.is_closed {
            tracing::debug!(
                state = "needs_recovery",
                "transaction dropped without commit or rollback; rollback deferred"
            );
            self.connection.needs_rollback = true;
        }
    }
}
