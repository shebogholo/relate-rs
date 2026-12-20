# relate-postgres

An async PostgreSQL driver for Rust, without libpq. It is part of
[relate](https://github.com/shebogholo/relate-rs).

```rust,no_run
use std::time::Duration;

use relate_postgres::{Config, Connection, Decimal};

# async fn run() -> Result<(), relate_postgres::Error> {
let config: Config = "postgres://app:secret@localhost/shop".parse()?;
let mut conn = Connection::connect(config).await?;

let total: Decimal = conn
    .query_one("SELECT sum(amount) FROM payments WHERE account = $1", &[&42i64])
    .timeout(Duration::from_secs(2))
    .await?
    .get(0)?;

let mut stream = conn.query_stream("SELECT id FROM events", &[]).await?;
while let Some(row) = stream.try_next().await? {
    let _id: i64 = row.get(0)?;
}
# let _ = total;
# Ok(())
# }
```

## Connection settings

You can parse a configuration from
`postgres://user:password@host:port,host2:port2/database?key=value` or build one
with `Config::new().host(..).user(..)`.

| Key | Default | Meaning |
|---|---|---|
| `sslmode` | `verify-full` for remote hosts, `prefer` for local | `disable`, `prefer`, `require`, `verify-ca`, `verify-full`, `insecure` |
| `sslrootcert` | Mozilla roots | PEM file, or `system` for the OS store (feature `native-roots`) |
| `sslcert`, `sslkey` | none | Client certificate |
| `sslnegotiation` | `postgres` | `direct` for direct TLS (PostgreSQL 17+) |
| `channel_binding` | `prefer` | `disable`, `prefer`, `require` |
| `connect_timeout` | 10 s | Per host, in seconds |
| `statement_timeout` | none | Timeout for every operation (queries, `batch_execute`, `prepare`, transactions, COPY, each stream fetch), in milliseconds |
| `session_reset` | `standard` | What the pool's reset clears: `none`, `standard` or `discard_all` |
| `recovery_timeout` | 5000 | Recovery deadline, in milliseconds |
| `statement_cache_size` | 100 | Prepared statements kept per connection; 0 disables |
| `fetch_size` | 1000 | Rows per round trip in `query_stream` |
| `application_name`, `options` | none | Sent at startup |
| `host` | | Extra host; a path starting with `/` is a Unix socket directory |

Unlike libpq, `require` verifies the certificate too. Only `insecure` skips
verification.

Authentication rules: SCRAM must end with the server proving it knows the
password, or the connection is refused. With `channel_binding=require`, only a
completed SCRAM-SHA-256-PLUS exchange is accepted. A cleartext password is sent
only over TLS with a verified server, unless `allow_cleartext_over_plain` is
set.

## Types

| PostgreSQL | Rust |
|---|---|
| `bool` | `bool` |
| `int2`, `int4`, `int8`, `oid` | `i8`…`i64`, `u16`…`u64`, `i128` (range-checked both ways) |
| `numeric` | `Decimal` (exact), integers when integral, `rust_decimal::Decimal` (feature) |
| `float4`, `float8` | `f32`, `f64` |
| `text`, `varchar`, `bpchar`, `name` | `String`, `&str` |
| `bytea` | `Vec<u8>`, `&[u8]`, `Bytes` |
| `interval` | `Interval` |
| `date`, `time`, `timestamp`, `timestamptz` | `chrono` or `time` types (features) |
| `uuid` | `uuid::Uuid` (feature) |
| `json`, `jsonb` | `serde_json::Value` (feature), `String` |
| one-dimensional arrays | `Vec<T>`, `Vec<Option<T>>` |
| any other type | `String` (sent and received as text) |

Conversions return an error instead of losing data. A `numeric` with a fraction
cannot decode into `i64`, `NaN` cannot decode into `Decimal`, and a timestamp
with nanoseconds is rejected instead of being truncated to microseconds.

## Failure behavior

| Operation | Server error | Timeout | Future dropped | Connection lost |
|---|---|---|---|---|
| `query`, `query_one`, `query_opt`, `execute` | `Err` with SQLSTATE; connection `Ready` | Cancelled on server; `ErrorKind::Timeout`; `Ready` after recovery | Connection `NeedsRecovery`; next call cancels and drains | `ConnectionLost`; `Closed` |
| `prepare` | As above | n/a | As above | As above |
| `batch_execute` | First error returned; rest of the batch skipped by the server | n/a | As above | As above |
| `query_stream` / `RowStream::try_next` | `Err`; stream ends; `Ready` | Wrap in `tokio::time::timeout`; dropping is safe | `Sync` sent and drained on next use | As above |
| `pipeline` | Whole pipeline fails and none of it takes effect (one implicit transaction); `row_offset` names the failing statement | As `query` | As `query` | As above |
| `begin`, `commit`, `rollback` | `commit` of a failed transaction returns `Err` | As `query` | Dropped `Transaction` is rolled back before the next statement | As above |
| `copy_in` / `CopyIn::send` / `finish` | `finish` returns the error | n/a | `CopyFail` sent on next use; nothing is copied | As above |
| `copy_out` / `CopyOut::next` | `Err`; `Ready` | n/a | Remaining data drained on next use | As above |
| `next_notification` | n/a | Wrap in `tokio::time::timeout`; safe | Safe | As above |
| `CancelToken::cancel` | Statement fails with `QueryCanceled` | Bounded by `recovery_timeout` | Safe | n/a |

A timeout reports `is_outcome_unknown() == false` only when recovery saw the
server confirm the cancel (SQLSTATE 57014); otherwise the statement may have
completed, and a write must not be retried blindly.

The connection is closed, with an error, if the session's `client_encoding`
changes away from UTF8 (for example after `SET client_encoding`).

Recovery after a dropped future sends a CancelRequest first, so a long
statement does not hold up the next call. If recovery does not finish within
`recovery_timeout`, the connection is closed.

## Limits

- Passwords that need SASLprep normalisation (some non-ASCII passwords) are
  sent as is.
- Multi-dimensional arrays, ranges, composite types and geometric types
  decode as text only.
- GSSAPI and SSPI authentication are not supported.

The `chrono` crate is unmaintained (RUSTSEC-2026-0543). The `chrono` feature
remains for existing code; prefer the `time` feature in new code.
