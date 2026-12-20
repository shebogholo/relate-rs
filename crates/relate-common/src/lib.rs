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

mod base64;
pub mod decimal;
pub mod error;
pub mod interval;
pub mod pool;
pub mod secret;
pub mod state;
pub mod stream;
#[cfg(feature = "tls")]
pub mod tls;
pub mod wire;

pub use base64::{decode as base64_decode, encode as base64_encode};
pub use decimal::Decimal;
pub use error::{DatabaseError, Error, ErrorKind, Result};
pub use interval::Interval;
pub use pool::PoolableConnection;
pub use secret::Secret;
pub use state::ConnectionState;
pub use stream::Stream;
#[cfg(feature = "tls")]
pub use tls::{TlsConfig, TlsMode};
