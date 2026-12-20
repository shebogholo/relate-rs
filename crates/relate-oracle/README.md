# relate-oracle

An async Oracle Database driver for Rust. It implements the TNS/TTC protocol
directly, without Oracle Instant Client, and is part of
[relate](https://github.com/shebogholo/relate-rs).

```rust,no_run
use std::time::Duration;

use relate_oracle::{Config, Connection, Decimal, Out};

# async fn run() -> Result<(), relate_oracle::Error> {
let config: Config = "oracle://app:secret@db.example.com:1521/FREEPDB1".parse()?;
let mut conn = Connection::connect(config).await?;

let total: Decimal = conn
    .query_one("SELECT SUM(amount) FROM payments WHERE account = :1", &[&42i64])
    .timeout(Duration::from_secs(2))
    .await?
    .get(0)?;

let mut tx = conn.begin().await?;
tx.execute_named("UPDATE accounts SET balance = balance - :amt WHERE id = :id", &[("amt", &total), ("id", &42i64)])
    .await?;
tx.commit().await?;

let doubled = Out::number();
let values = conn.call("BEGIN :1 := :2 * 2; END;", &[&doubled, &21]).await?;
let result: i64 = values.get(0)?;
# let _ = result;
# Ok(())
# }
```

CI tests the driver against Oracle Database 21c XE and 23ai Free. Oracle 19c
uses the same protocol paths but is not part of the public CI runs. TCPS (TLS)
is tested through a TLS terminator in front of the database: certificate and
host name verification, queries, server errors and timeouts with breaks all run
over TLS. A native Oracle TCPS listener with a wallet is not part of the
suite.

## Connection settings

You can build a configuration from an Oracle URL
(`oracle://user:password@host:port/service?key=value`), Easy Connect
(`user/password@tcps://host1:2484,host2/service`), or a connect descriptor
(`(DESCRIPTION=(ADDRESS_LIST=...)(CONNECT_DATA=(SERVICE_NAME=...)))`). You can
also use `Config::new().host(..).service_name(..).user(..).password(..)`.
The driver tries addresses in order and follows listener redirects.

| Key | Default | Meaning |
|---|---|---|
| `protocol` | `tcp` | `tcp` or `tcps` (TLS) |
| `tls` | `verify-full` for `tcps` | `verify-full`, `verify-ca`, `require`, `insecure` |
| `tls_root_certificates`, `tls_client_certificate`, `tls_client_key`, `tls_server_name` | Mozilla roots, none | TLS files and name override |
| `connect_timeout` | 20 s | Per address, including TLS and authentication |
| `retry_count`, `retry_delay` | 0, 1 s | Rounds over the address list |
| `statement_timeout` | none | Default timeout for every call |
| `recovery_timeout` | 5 s | Deadline for recovering after a timeout or dropped future |
| `prefetch_rows` | 100 | Rows returned with the execute round trip |
| `array_size` | 100 | Rows per fetch round trip |
| `statement_cache_size` | 100 | Cursors kept per connection (LRU); 0 disables |
| `time_zone` | `+00:00` | Session time zone, set at login |
| `max_message_size` | 256 MiB | Largest single response message accepted from the server |
| `max_value_size` | 64 MiB | Largest single column value (also bounds inline CLOB/BLOB) |
| `sdu` | 8192 | Session data unit requested from the listener |
| `mode` | `normal` | `sysdba`, `sysoper` |
| `edition`, `server` | none | Edition-based redefinition; `dedicated` or `pooled` |
| `log_statements` | false | Record SQL text in tracing spans (bind values are never logged) |

Durations accept `500ms`, `2s` or plain seconds. The password is held in a
`Secret`: wiped on drop and printed as `***`. Authentication uses O5LOGON with
11g or 12c password verifiers; the server must prove it knows the verifier
before the connection is returned.

## Types

| Oracle | Rust |
|---|---|
| `NUMBER`, `BINARY_INTEGER` | `Decimal` (exact), `i8`…`i128`, `u8`…`u128` (range-checked), `Float` (explicitly lossy), `rust_decimal::Decimal` (feature) |
| `BINARY_FLOAT`, `BINARY_DOUBLE` | `f32`, `f64` |
| `VARCHAR2`, `CHAR`, `LONG`, `CLOB` | `String` |
| `NVARCHAR2`, `NCHAR`, `NCLOB` | `String` (decoded from AL16UTF16); bind with `NString` |
| `RAW`, `LONG RAW`, `BLOB` | `Vec<u8>` |
| `DATE`, `TIMESTAMP` | `Timestamp`, `chrono::NaiveDateTime`, `time::PrimitiveDateTime` (features) |
| `TIMESTAMP WITH TIME ZONE` | `Timestamp` with offset or region, `chrono::DateTime<Utc/FixedOffset>`, `time::OffsetDateTime` |
| `INTERVAL DAY TO SECOND`, `INTERVAL YEAR TO MONTH` | `Interval` |
| `BOOLEAN` (23ai) | `bool`; also from `NUMBER` 0/1 |
| `ROWID`, `UROWID` | `String` |
| anything | `Value` for dynamic code; `Option<T>` for NULL |

Conversions return an error instead of silently losing data. `NUMBER` does not
decode into `f64` unless you use `Float`. Out-of-range integers, truncated
values, and a `DATE` with a time of day decoded into `NaiveDate` are also
errors. Nanoseconds are preserved. The driver rejects `Decimal` values with
more than 40 significant digits when binding them.

## Failure behavior

| Operation | Server error | Timeout | Future dropped | Connection lost |
|---|---|---|---|---|
| `query`, `query_one`, `query_opt`, `execute` (and `_named`) | `Err` with `ORA-nnnnn`, message, position; connection `Ready` | Break sent, reset completed; `ErrorKind::Timeout`; `Ready` after recovery, else `Closed` | `NeedsRecovery`; next call drains or breaks and resets | `ConnectionLost`; `Closed` |
| Error part-way through a fetch | `Err`; rows already fetched are discarded; `Ready` | As above | As above | As above |
| `call` (PL/SQL with `Out`/`InOut`) | `Err`; OUT values not returned; `Ready` | As above | As above | As above |
| `begin`, `commit`, `rollback` | `Err`; `begin` refuses if uncommitted work exists | As above | Dropped `Transaction` is rolled back before the next statement | As above |
| `ping` | `Err` | As above | As above | As above |
| `close` | Logged; socket closed | Bounded by `recovery_timeout` | Socket closed | Socket closed |

Statements invalidated by the server (ORA-01003, ORA-04068, changed column
types) are parsed again once, automatically. `is_retryable()` is true only for
deadlocks and serialization failures, or when the request never reached the
server.

## Timeouts and cancellation

Recovery after a timeout or dropped future:

1. A request that was not sent yet is discarded.
2. Otherwise the driver lets the response finish for a short grace period,
   then sends a break and completes Oracle's reset handshake.
3. If that does not finish within `recovery_timeout`, the connection is
   closed. It never reports `Ready` while unusable.

Breaks go out of band (TCP urgent data) when the server and the network path
support it; this interrupts sleeps and lock waits immediately. Otherwise they
go in band: CPU-bound statements stop within milliseconds, but a call that is
waiting (`DBMS_SESSION.SLEEP`, a row lock) sees the break only when the wait
ends, so such calls usually end with the connection closed. Servers with
`DISABLE_OOB=ON` (common in container images), TCPS connections and proxies
that drop urgent data get in-band breaks; the driver detects this during
login.

## Limits

- Native Network Encryption is not supported; use TCPS. A server that
  requires it is refused at connect with a clear error.
- The database character set must be AL32UTF8 or UTF8, the national
  character set AL16UTF16 or UTF8.
- Not yet supported: LOB streaming and LOB OUT binds (CLOB/BLOB columns are
  fetched inline up to `max_value_size`), DML `RETURNING INTO`, REF CURSOR and
  object columns, implicit result sets, array DML, DRCP session tagging,
  token authentication, and decoding `JSON`/`VECTOR` values.
- Selecting a REF CURSOR or object column is a protocol error that closes
  the connection, because its rows cannot be skipped safely. The connection
  reports `Closed`; it is never reused in an unknown state.
- Oracle cannot upgrade a plain connection to TLS, so TLS is used only for
  `tcps` addresses. Use `tcps` for every remote database.

Protocol knowledge comes from python-oracledb thin mode; see `NOTICE`.

The `chrono` crate is unmaintained (RUSTSEC-2026-0543). The `chrono` feature
remains for existing code; prefer the `time` feature in new code.
