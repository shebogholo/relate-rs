use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use relate_common::{ConnectionState, DatabaseError, Error, ErrorKind, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::{Config, Host};
use crate::proto::backend::{self, Message, Notification, TransactionStatus};
use crate::proto::frontend;
use crate::proto::sqlstate;
use crate::statement::StatementCache;

const READ_CHUNK: usize = 8 * 1024;
const WRITE_FLUSH_THRESHOLD: usize = 64 * 1024;
const MAX_PARAMETERS: usize = 1024;
pub(crate) const STARTUP_MESSAGE_LIMIT: usize = 64 * 1024;
pub(crate) const REQUIRED_ENCODING: &str = "UTF8";

pub type NoticeHandler = Arc<dyn Fn(&DatabaseError) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct BackendKey {
    pub(crate) process_id: i32,
    pub(crate) secret_key: Bytes,
}

impl fmt::Debug for BackendKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackendKey")
            .field("process_id", &self.process_id)
            .field("secret_key", &"***")
            .finish()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Endpoint {
    pub(crate) host: Host,
    pub(crate) port: u16,
    pub(crate) is_tls: bool,
    pub(crate) is_peer_verified: bool,
}

pub struct Connection {
    pub(crate) stream: Stream,
    pub(crate) read_buf: BytesMut,
    pub(crate) write_buf: BytesMut,
    pub(crate) config: Arc<Config>,
    pub(crate) endpoint: Endpoint,
    pub(crate) backend_key: Option<BackendKey>,
    pub(crate) parameters: HashMap<String, String>,
    pub(crate) transaction: TransactionStatus,
    pub(crate) pending_syncs: usize,
    pub(crate) needs_sync: bool,
    pub(crate) is_copy_in: bool,
    pub(crate) is_in_call: bool,
    pub(crate) is_closed: bool,
    pub(crate) pending_rollback: Option<String>,
    pub(crate) statements: StatementCache,
    pub(crate) next_statement_id: u64,
    pub(crate) notifications: VecDeque<Notification>,
    pub(crate) notice_handler: Option<NoticeHandler>,
    pub(crate) protocol_minor: i32,
    pub(crate) message_limit: usize,
    pub(crate) was_cancel_confirmed: bool,
    pub(crate) is_cancel_conclusive: bool,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("host", &self.endpoint.host)
            .field("port", &self.endpoint.port)
            .field("is_tls", &self.endpoint.is_tls)
            .field("state", &self.state())
            .field("transaction", &self.transaction)
            .finish_non_exhaustive()
    }
}

impl Connection {
    pub fn state(&self) -> ConnectionState {
        if self.is_closed {
            ConnectionState::Closed
        } else if self.needs_recovery() {
            ConnectionState::NeedsRecovery
        } else {
            ConnectionState::Ready
        }
    }

    pub(crate) fn needs_recovery(&self) -> bool {
        self.is_in_call
            || self.pending_syncs > 0
            || self.needs_sync
            || self.is_copy_in
            || self.pending_rollback.is_some()
            || !self.write_buf.is_empty()
    }

    pub fn is_closed(&self) -> bool {
        self.is_closed
    }

    pub fn is_in_transaction(&self) -> bool {
        self.transaction != TransactionStatus::Idle
    }

    pub fn transaction_status(&self) -> TransactionStatus {
        self.transaction
    }

    pub fn parameter(&self, name: &str) -> Option<&str> {
        self.parameters.get(name).map(String::as_str)
    }

    pub fn server_version(&self) -> Option<&str> {
        self.parameter("server_version")
    }

    pub fn process_id(&self) -> Option<i32> {
        self.backend_key.as_ref().map(|key| key.process_id)
    }

    pub fn protocol_version(&self) -> (i32, i32) {
        (3, self.protocol_minor)
    }

    pub fn is_tls(&self) -> bool {
        self.endpoint.is_tls
    }

    pub fn set_notice_handler(&mut self, handler: Option<NoticeHandler>) {
        self.notice_handler = handler;
    }

    pub fn take_notifications(&mut self) -> Vec<Notification> {
        self.notifications.drain(..).collect()
    }

    pub(crate) fn mark_closed(&mut self, reason: &Error) {
        if !self.is_closed {
            tracing::debug!(
                target: "relate::postgres",
                from_state = %self.state(),
                to_state = "closed",
                reason = %reason,
                "connection closed"
            );
        }
        self.is_closed = true;
    }

    pub(crate) fn fail(&mut self, error: Error) -> Error {
        if !error.is_connection_usable() {
            self.mark_closed(&error);
        }
        error
    }

    pub(crate) fn ensure_open(&self) -> Result<(), Error> {
        if self.is_closed {
            return Err(Error::new(
                ErrorKind::ConnectionLost,
                "connection is closed; open a new connection or let the pool replace it",
            )
            .with_reached_server(false));
        }
        Ok(())
    }

    pub(crate) async fn flush(&mut self) -> Result<(), Error> {
        while !self.write_buf.is_empty() {
            let written = match self.stream.write_buf(&mut self.write_buf).await {
                Ok(written) => written,
                Err(error) => return Err(self.fail(Error::connection_lost(error))),
            };
            if written == 0 {
                let error = Error::new(ErrorKind::ConnectionLost, "server stopped accepting data");
                return Err(self.fail(error));
            }
        }
        if let Err(error) = self.stream.flush().await {
            return Err(self.fail(Error::connection_lost(error)));
        }
        Ok(())
    }

    pub(crate) async fn flush_if_large(&mut self) -> Result<(), Error> {
        if self.write_buf.len() >= WRITE_FLUSH_THRESHOLD {
            self.flush().await?;
        }
        Ok(())
    }

    pub(crate) async fn read_message(&mut self) -> Result<Message, Error> {
        loop {
            match backend::decode(&mut self.read_buf, self.message_limit) {
                Ok(Some(message)) => {
                    if let Some(message) = self.absorb_async(message)? {
                        return Ok(message);
                    }
                }
                Ok(None) => self.fill_read_buf().await?,
                Err(error) => return Err(self.fail(error)),
            }
        }
    }

    async fn fill_read_buf(&mut self) -> Result<(), Error> {
        self.read_buf.reserve(READ_CHUNK);
        match self.stream.read_buf(&mut self.read_buf).await {
            Ok(0) => Err(self.fail(Error::new(
                ErrorKind::ConnectionLost,
                "server closed the connection",
            ))),
            Ok(_) => Ok(()),
            Err(error) => Err(self.fail(Error::connection_lost(error))),
        }
    }

    fn absorb_async(&mut self, message: Message) -> Result<Option<Message>, Error> {
        match message {
            Message::NoticeResponse(notice) => {
                self.deliver_notice(&notice);
                Ok(None)
            }
            Message::ParameterStatus { name, value } => {
                self.accept_parameter(name, value)?;
                Ok(None)
            }
            Message::Notification(notification) => {
                self.queue_notification(notification);
                Ok(None)
            }
            Message::ReadyForQuery(status) => {
                self.transaction = status;
                self.pending_syncs = self.pending_syncs.checked_sub(1).ok_or_else(|| {
                    let error = Error::protocol("server sent ReadyForQuery that was not requested");
                    self.is_closed = true;
                    error
                })?;
                Ok(Some(Message::ReadyForQuery(status)))
            }
            Message::ErrorResponse(error) if is_fatal(&error) => {
                let kind = sqlstate::kind_for(&error.code);
                let error = Error::database(kind, error).with_connection_usable(false);
                Err(self.fail(error))
            }
            other => Ok(Some(other)),
        }
    }

    fn accept_parameter(&mut self, name: String, value: String) -> Result<(), Error> {
        if let Some(reason) = unsupported_parameter_value(&name, &value) {
            return Err(self.fail(Error::config(reason)));
        }
        if !self.parameters.contains_key(&name) && self.parameters.len() >= MAX_PARAMETERS {
            let error = Error::protocol(format!(
                "server sent more than {MAX_PARAMETERS} session parameters"
            ));
            return Err(self.fail(error));
        }
        self.parameters.insert(name, value);
        Ok(())
    }

    fn deliver_notice(&self, notice: &DatabaseError) {
        match &self.notice_handler {
            Some(handler) => handler(notice),
            None => {
                tracing::info!(target: "relate::postgres", code = %notice.code, "{}", notice.message)
            }
        }
    }

    fn queue_notification(&mut self, notification: Notification) {
        if self.notifications.len() >= self.config.max_queued_notifications {
            tracing::warn!(
                target: "relate::postgres",
                channel = %notification.channel,
                limit = self.config.max_queued_notifications,
                "notification queue is full; dropping the oldest notification"
            );
            self.notifications.pop_front();
        }
        self.notifications.push_back(notification);
    }

    pub async fn next_notification(&mut self) -> Result<Notification, Error> {
        loop {
            if let Some(notification) = self.notifications.pop_front() {
                return Ok(notification);
            }
            self.prepare_for_call().await?;
            match backend::decode(&mut self.read_buf, self.message_limit) {
                Ok(Some(message)) => {
                    if let Some(other) = self.absorb_async(message)? {
                        return Err(self.fail(unexpected(&other)));
                    }
                }
                Ok(None) => self.fill_read_buf().await?,
                Err(error) => return Err(self.fail(error)),
            }
        }
    }

    pub(crate) fn begin_exchange(&mut self) {
        self.is_in_call = true;
    }

    pub(crate) fn end_exchange(&mut self) {
        self.is_in_call = false;
    }

    pub(crate) async fn read_until_ready(
        &mut self,
        mut first_error: Option<DatabaseError>,
    ) -> Result<(), Error> {
        while self.pending_syncs > 0 {
            match self.read_message().await? {
                Message::ErrorResponse(error) if first_error.is_none() => first_error = Some(error),
                _ => {}
            }
        }
        match first_error {
            Some(error) => Err(database_error(error)),
            None => Ok(()),
        }
    }

    pub async fn recover(&mut self) -> Result<(), Error> {
        self.recover_with(true).await
    }

    pub(crate) async fn recover_with(&mut self, may_cancel: bool) -> Result<(), Error> {
        self.ensure_open()?;
        if !self.needs_recovery() {
            return Ok(());
        }
        let limit = self.config.recovery_timeout;
        tracing::debug!(target: "relate::postgres", from_state = "needs_recovery", to_state = "recovering", "recovering connection");
        let outcome = tokio::time::timeout(limit, self.drain_to_known_point(may_cancel)).await;
        let result = match outcome {
            Ok(Ok(())) => self.run_pending_rollback().await,
            Ok(Err(error)) => Err(error),
            Err(_) => Err(Error::new(
                ErrorKind::Timeout,
                format!(
                    "connection recovery did not finish within {limit:?}; the connection was closed"
                ),
            )),
        };
        match result {
            Ok(()) => {
                tracing::debug!(target: "relate::postgres", to_state = "ready", "connection recovered");
                Ok(())
            }
            Err(error) => {
                let error = error.with_connection_usable(false);
                self.mark_closed(&error);
                Err(error)
            }
        }
    }

    async fn drain_to_known_point(&mut self, may_cancel: bool) -> Result<(), Error> {
        if self.is_copy_in {
            frontend::copy_fail(&mut self.write_buf, "copy abandoned by the client")?;
            self.is_copy_in = false;
        }
        if self.needs_sync {
            frontend::sync(&mut self.write_buf);
            self.pending_syncs += 1;
            self.needs_sync = false;
        }
        self.flush().await?;
        if may_cancel && self.pending_syncs > 0 {
            self.cancel_running().await;
        }
        self.was_cancel_confirmed = false;
        while self.pending_syncs > 0 {
            if let Message::ErrorResponse(error) = self.read_message().await? {
                self.was_cancel_confirmed |= error.code == sqlstate::QUERY_CANCELED;
            }
        }
        self.end_exchange();
        Ok(())
    }

    async fn run_pending_rollback(&mut self) -> Result<(), Error> {
        let Some(sql) = self.pending_rollback.take() else {
            return Ok(());
        };
        if self.transaction == TransactionStatus::Idle {
            return Ok(());
        }
        self.simple_exchange(&sql).await.map(|_| ())
    }

    pub(crate) async fn cancel_running(&mut self) {
        if let Err(error) = crate::cancel::send_cancel(self).await {
            tracing::warn!(
                target: "relate::postgres",
                error = %error,
                "cancel request failed; waiting for the statement to finish instead"
            );
        }
    }

    pub(crate) async fn prepare_for_call(&mut self) -> Result<(), Error> {
        self.ensure_open()?;
        if self.needs_recovery() {
            self.recover().await?;
        }
        Ok(())
    }

    pub(crate) async fn simple_exchange(&mut self, sql: &str) -> Result<Vec<String>, Error> {
        self.begin_exchange();
        frontend::query(&mut self.write_buf, sql)?;
        self.pending_syncs += 1;
        self.flush().await?;
        let mut tags = Vec::new();
        let mut first_error = None;
        while self.pending_syncs > 0 {
            match self.read_message().await? {
                Message::CommandComplete(tag) => tags.push(tag),
                Message::ErrorResponse(error) if first_error.is_none() => first_error = Some(error),
                Message::CopyInResponse => {
                    frontend::copy_fail(
                        &mut self.write_buf,
                        "COPY FROM STDIN is not supported by batch_execute",
                    )?;
                    self.flush().await?;
                }
                Message::RowDescription(_)
                | Message::CloseComplete
                | Message::DataRow(_)
                | Message::EmptyQueryResponse
                | Message::ErrorResponse(_)
                | Message::CopyOutResponse
                | Message::CopyData(_)
                | Message::CopyDone
                | Message::ReadyForQuery(_) => {}
                other => return Err(self.fail(unexpected(&other))),
            }
        }
        self.end_exchange();
        match first_error {
            Some(error) => Err(database_error(error)),
            None => Ok(tags),
        }
    }

    pub(crate) fn call_timeout(&self, requested: Option<Duration>) -> Option<Duration> {
        requested.or(self.config.statement_timeout)
    }

    pub(crate) async fn timed_out(&mut self, limit: Duration) -> Error {
        tracing::debug!(target: "relate::postgres", timeout = ?limit, "call timed out; cancelling on the server");
        let recovered = self.recover().await;
        let is_cancel_confirmed =
            recovered.is_ok() && self.was_cancel_confirmed && self.is_cancel_conclusive;
        self.is_cancel_conclusive = false;
        let message = if is_cancel_confirmed {
            format!(
                "call did not finish within {limit:?}; the server confirmed it was cancelled, so it had no effect"
            )
        } else {
            format!(
                "call did not finish within {limit:?}; a cancel was sent, but the statement may have completed first, so its outcome is unknown"
            )
        };
        let base =
            Error::new(ErrorKind::Timeout, message).with_outcome_unknown(!is_cancel_confirmed);
        match recovered {
            Ok(()) => base.with_connection_usable(true),
            Err(recovery) => base
                .with_connection_usable(false)
                .with_context(format!("recovery failed ({recovery})")),
        }
    }

    pub(crate) fn next_statement_name(&mut self) -> String {
        self.next_statement_id += 1;
        format!("relate_s{}", self.next_statement_id)
    }

    pub(crate) fn queue_evicted_closes(&mut self) -> Result<(), Error> {
        for name in self.statements.take_evicted() {
            frontend::close(&mut self.write_buf, frontend::TARGET_STATEMENT, &name)?;
        }
        Ok(())
    }

    pub async fn close(mut self) {
        if self.is_closed {
            return;
        }
        frontend::terminate(&mut self.write_buf);
        let _ = tokio::time::timeout(self.config.recovery_timeout, async {
            if let Err(error) = self.flush().await {
                tracing::debug!(target: "relate::postgres", error = %error, "terminate message was not delivered");
            }
            if let Err(error) = self.stream.shutdown().await {
                tracing::debug!(target: "relate::postgres", error = %error, "socket shutdown failed");
            }
        })
        .await;
        self.is_closed = true;
    }
}

fn unsupported_parameter_value(name: &str, value: &str) -> Option<String> {
    match (name, value) {
        ("client_encoding", REQUIRED_ENCODING) | ("integer_datetimes", "on") => None,
        ("client_encoding", other) => Some(format!(
            "client_encoding changed to {other:?}; relate requires UTF8, so the connection was closed"
        )),
        ("integer_datetimes", other) => Some(format!(
            "integer_datetimes is {other:?}; relate requires integer timestamps, so the connection was closed"
        )),
        _ => None,
    }
}

fn is_fatal(error: &DatabaseError) -> bool {
    matches!(error.severity.as_deref(), Some("FATAL" | "PANIC"))
}

pub(crate) fn database_error(error: DatabaseError) -> Error {
    let kind = sqlstate::kind_for(&error.code);
    Error::database(kind, error)
}

pub(crate) fn unexpected(message: &Message) -> Error {
    Error::protocol(format!(
        "unexpected message from server: {}",
        message_name(message)
    ))
}

fn message_name(message: &Message) -> &'static str {
    match message {
        Message::Authentication(_) => "Authentication",
        Message::BackendKeyData { .. } => "BackendKeyData",
        Message::ParameterStatus { .. } => "ParameterStatus",
        Message::ReadyForQuery(_) => "ReadyForQuery",
        Message::RowDescription(_) => "RowDescription",
        Message::DataRow(_) => "DataRow",
        Message::CommandComplete(_) => "CommandComplete",
        Message::ErrorResponse(_) => "ErrorResponse",
        Message::NoticeResponse(_) => "NoticeResponse",
        Message::ParseComplete => "ParseComplete",
        Message::BindComplete => "BindComplete",
        Message::CloseComplete => "CloseComplete",
        Message::NoData => "NoData",
        Message::PortalSuspended => "PortalSuspended",
        Message::ParameterDescription(_) => "ParameterDescription",
        Message::EmptyQueryResponse => "EmptyQueryResponse",
        Message::Notification(_) => "NotificationResponse",
        Message::CopyInResponse => "CopyInResponse",
        Message::CopyOutResponse => "CopyOutResponse",
        Message::CopyBothResponse => "CopyBothResponse",
        Message::CopyData(_) => "CopyData",
        Message::CopyDone => "CopyDone",
        Message::NegotiateProtocolVersion { .. } => "NegotiateProtocolVersion",
    }
}
