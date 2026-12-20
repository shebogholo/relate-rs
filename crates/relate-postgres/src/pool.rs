use relate_common::{ConnectionState, Error, PoolableConnection};

use crate::config::{Config, SessionReset};
use crate::connection::Connection;

impl PoolableConnection for Connection {
    type Config = Config;

    async fn connect(config: &Self::Config) -> Result<Self, Error> {
        Connection::connect(config.clone()).await
    }

    fn state(&self) -> ConnectionState {
        Connection::state(self)
    }

    fn is_in_transaction(&self) -> bool {
        Connection::is_in_transaction(self)
    }

    async fn recover(&mut self) -> Result<(), Error> {
        Connection::recover(self).await
    }

    async fn ping(&mut self) -> Result<(), Error> {
        Connection::ping(self).await
    }

    async fn reset(&mut self) -> Result<(), Error> {
        Connection::recover(self).await?;
        if Connection::is_in_transaction(self) {
            self.simple_exchange(crate::transaction::ROLLBACK).await?;
        }
        let mode = self.config.session_reset;
        if let Some(sql) = mode.sql() {
            self.simple_exchange(sql).await?;
            self.notifications.clear();
        }
        if mode == SessionReset::DiscardAll {
            self.statements.clear_forgotten();
        }
        Ok(())
    }

    async fn close(self) {
        Connection::close(self).await;
    }
}
