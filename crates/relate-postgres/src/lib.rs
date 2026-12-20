#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        non_snake_case,
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]
#![doc = include_str!("../README.md")]

mod call;
mod cancel;
mod config;
mod connect;
mod connection;
mod copy;
mod pipeline;
mod pool;
pub mod proto;
mod query;
mod row;
mod statement;
mod stream;
mod transaction;
pub mod types;

pub use call::Call;
pub use cancel::CancelToken;
pub use config::{ChannelBinding, Config, Host, SessionReset};
pub use connection::{Connection, NoticeHandler};
pub use copy::{CopyIn, CopyOut};
pub use pipeline::{Pipeline, QueryResult};
pub use proto::backend::{Notification, TransactionStatus};
pub use query::Params;
pub use relate_common::{
    ConnectionState, DatabaseError, Decimal, Error, ErrorKind, Interval, Result, Secret,
};
#[cfg(feature = "tls")]
pub use relate_common::{TlsConfig, TlsMode};
pub use row::{Column, Row, RowIndex};
pub use statement::Statement;
pub use stream::RowStream;
pub use transaction::{IsolationLevel, Transaction};
pub use types::{FromSql, SqlValue, ToSql, Type};
