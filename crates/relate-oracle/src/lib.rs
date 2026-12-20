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

mod batch;
mod cache;
mod call;
mod config;
mod connection;
mod error;
mod execute;
#[doc(hidden)]
pub mod fuzzing;
mod lob;
mod pool;
pub mod proto;
mod row;
mod session;
mod statement;
mod transport;
pub mod types;

pub use relate_common::{
    ConnectionState, DatabaseError, Decimal, Error, ErrorKind, Interval, Secret,
};

pub use batch::{BatchOutcome, BatchRowError, ExecuteMany};
pub use config::{Address, AuthMode, Config, Protocol, Purity, SessionReset};
pub use connection::{
    Connection, FromOutput, NamedParam, Param, ServerVersion, Statement, Transaction,
};
pub use error::kind_for as error_kind_for_code;
pub use row::{ColumnIndex, Row};
pub use types::{
    Column, Date, Float, FromSql, InOut, Lob, LobKind, NString, OracleType, Out, OutValues,
    RefCursor, TimeZone, Timestamp, ToSql, Value, Vector,
};
