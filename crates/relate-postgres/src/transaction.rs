use std::ops::{Deref, DerefMut};

use relate_common::{Error, ErrorKind};

use crate::connection::Connection;

pub(crate) const ROLLBACK: &str = "ROLLBACK";
const BEGIN: &str = "BEGIN";
const COMMIT: &str = "COMMIT";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl IsolationLevel {
    fn sql(self) -> &'static str {
        match self {
            Self::ReadCommitted => "BEGIN ISOLATION LEVEL READ COMMITTED",
            Self::RepeatableRead => "BEGIN ISOLATION LEVEL REPEATABLE READ",
            Self::Serializable => "BEGIN ISOLATION LEVEL SERIALIZABLE",
        }
    }
}

#[derive(Debug)]
pub struct Transaction<'c> {
    connection: &'c mut Connection,
    savepoint: Option<String>,
    depth: u32,
    is_finished: bool,
}

impl Connection {
    pub async fn begin(&mut self) -> Result<Transaction<'_>, Error> {
        self.begin_with(BEGIN).await
    }

    pub async fn begin_with_isolation(
        &mut self,
        level: IsolationLevel,
    ) -> Result<Transaction<'_>, Error> {
        self.begin_with(level.sql()).await
    }

    async fn begin_with(&mut self, sql: &str) -> Result<Transaction<'_>, Error> {
        let limit = self.config.statement_timeout;
        crate::call::timed!(self, limit, self.open_transaction(sql))?;
        Ok(Transaction {
            connection: self,
            savepoint: None,
            depth: 0,
            is_finished: false,
        })
    }
}

impl Connection {
    async fn open_transaction(&mut self, sql: &str) -> Result<(), Error> {
        self.prepare_for_call().await?;
        if self.is_in_transaction() {
            return Err(Error::new(
                ErrorKind::Other,
                "a transaction is already open on this connection; use Transaction::begin for a savepoint",
            )
            .with_connection_usable(true));
        }
        self.simple_exchange(sql).await.map(|_| ())
    }
}

impl Transaction<'_> {
    pub async fn begin(&mut self) -> Result<Transaction<'_>, Error> {
        let depth = self.depth + 1;
        let name = format!("relate_sp{depth}");
        let sql = format!("SAVEPOINT {name}");
        let limit = self.connection.config.statement_timeout;
        crate::call::timed!(self.connection, limit, self.connection.run_simple(&sql))?;
        Ok(Transaction {
            connection: &mut *self.connection,
            savepoint: Some(name),
            depth,
            is_finished: false,
        })
    }

    pub async fn commit(mut self) -> Result<(), Error> {
        self.is_finished = true;
        let sql = match &self.savepoint {
            Some(name) => format!("RELEASE SAVEPOINT {name}"),
            None => COMMIT.to_owned(),
        };
        let tags = self.run_finishing(&sql).await?;
        if self.savepoint.is_none() && tags.iter().any(|tag| tag == ROLLBACK) {
            return Err(Error::new(
                ErrorKind::Other,
                "COMMIT was turned into ROLLBACK by the server because the transaction had already failed; nothing was committed",
            )
            .with_connection_usable(true));
        }
        Ok(())
    }

    pub async fn rollback(mut self) -> Result<(), Error> {
        self.is_finished = true;
        let sql = rollback_sql(self.savepoint.as_deref());
        self.run_finishing(&sql).await.map(|_| ())
    }

    async fn run_finishing(&mut self, sql: &str) -> Result<Vec<String>, Error> {
        let limit = self.connection.config.statement_timeout;
        let result = crate::call::timed!(self.connection, limit, self.connection.run_simple(sql));
        if result.is_err() && !self.connection.is_closed() && self.connection.is_in_transaction() {
            self.connection.pending_rollback = Some(rollback_sql(self.savepoint.as_deref()));
        }
        result
    }

    pub fn depth(&self) -> u32 {
        self.depth
    }
}

fn rollback_sql(savepoint: Option<&str>) -> String {
    match savepoint {
        Some(name) => format!("ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name}"),
        None => ROLLBACK.to_owned(),
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.connection
    }
}

impl DerefMut for Transaction<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.connection
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.is_finished {
            return;
        }
        tracing::debug!(target: "relate::postgres", depth = self.depth, "transaction dropped without commit; rollback deferred to the next call");
        let sql = rollback_sql(self.savepoint.as_deref());
        let pending = match (
            self.savepoint.is_some(),
            self.connection.pending_rollback.take(),
        ) {
            (false, _) => ROLLBACK.to_owned(),
            (true, Some(deeper)) => format!("{deeper}; {sql}"),
            (true, None) => sql,
        };
        self.connection.pending_rollback = Some(pending);
    }
}
