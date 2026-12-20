#![forbid(unsafe_code)]
#![cfg_attr(all(feature = "postgres", feature = "pool"), doc = include_str!("../README.md"))]

pub use relate_common::{
    ConnectionState, DatabaseError, Decimal, Error, ErrorKind, Interval, PoolableConnection,
    Result, Secret,
};
#[cfg(feature = "tls")]
pub use relate_common::{TlsConfig, TlsMode};

#[cfg(feature = "postgres")]
pub use relate_postgres as postgres;

#[cfg(feature = "oracle")]
pub use relate_oracle as oracle;

#[cfg(feature = "pool")]
pub use relate_pool as pool;
