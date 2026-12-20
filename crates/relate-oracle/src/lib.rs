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

mod cache;
mod call;
mod config;
mod connection;
mod error;
mod execute;
#[doc(hidden)]
pub mod fuzzing;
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

pub use config::{Address, AuthMode, Config, Protocol};
pub use connection::{
    Connection, FromOutput, NamedParam, Param, ServerVersion, Statement, Transaction,
};
pub use error::kind_for as error_kind_for_code;
pub use row::{ColumnIndex, Row};
pub use types::{
    Column, Date, Float, FromSql, InOut, NString, OracleType, Out, OutValues, TimeZone, Timestamp,
    ToSql, Value,
};
