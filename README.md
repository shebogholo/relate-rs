# relate

Async Rust drivers for **PostgreSQL** and **Oracle Database** that need no
native client library: no libpq, no Oracle Instant Client.

They are built for systems where a wrong answer costs money:

- **Every server error reaches you intact.** PostgreSQL SQLSTATE with message,
  detail, hint, constraint, table and column; Oracle `ORA-nnnnn` with its
  message. Each error is also classified (`ErrorKind::UniqueViolation`,
  `Deadlock`, `SerializationFailure`, ...).
- **A server error never breaks the connection.** The protocol's recovery is
  always completed, so the next statement runs on the same connection.
- **A connection's state is always known** (`Ready`, `NeedsRecovery`,
  `Closed`). It never reports healthy while it is unusable.
- **Timeouts stop the work on the server** (PostgreSQL CancelRequest, Oracle
  break/reset), then recover the connection.
- **Dropping a future is safe.** A cancelled call leaves the connection
  `NeedsRecovery`; the next call or the pool recovers it within a deadline,
  or closes it.
- **No silent data loss.** `numeric`/`NUMBER` decode exactly into `Decimal` or
  range-checked integers. A value that does not fit is an error, never a
  rounded number.
- **Transactions are explicit.** A transaction dropped without commit is
  rolled back before the connection is used again.
- `#![forbid(unsafe_code)]`, TLS verified by default for remote hosts,
  passwords wiped from memory after use and never printed.

## Crates

| Crate | What it is |
|---|---|
| `relate-sql` (imported as `relate`) | The one dependency most users add |
| `relate-postgres` | PostgreSQL driver |
| `relate-oracle` | Oracle driver (TNS/TTC thin protocol) |
| `relate-pool` | Pool that follows each connection's recovery state |
| `relate-common` | Shared errors, types, TLS and traits |

## PostgreSQL

```toml
[dependencies]
relate-sql = { version = "0.1", features = ["postgres", "pool", "chrono"] }
```

```rust,no_run
use std::time::Duration;

use relate::pool::Pool;
use relate::postgres::{Config, Connection};

# async fn run() -> Result<(), relate::Error> {
let config: Config = "postgres://app:secret@db.example.com/orders".parse()?;
let pool = Pool::<Connection>::builder(config)
    .max_size(20)
    .acquire_timeout(Duration::from_secs(3))
    .build()?;

let mut conn = pool.acquire().await?;
let rows = conn
    .query("SELECT id, name FROM animals WHERE species = $1", &[&"DOG"])
    .timeout(Duration::from_secs(2))
    .await?;
for row in &rows {
    let id: i64 = row.get("id")?;
    let name: &str = row.get("name")?;
    println!("{id} {name}");
}

let mut tx = conn.begin().await?;
tx.execute("UPDATE animals SET name = $1 WHERE id = $2", &[&"Rex", &7i64]).await?;
tx.commit().await?;
# Ok(())
# }
```

Supported: PostgreSQL 14 and later; protocol 3.0 and 3.2; TCP, TLS (including
direct TLS on PostgreSQL 17+) and Unix sockets; SCRAM-SHA-256 and
SCRAM-SHA-256-PLUS with channel binding; extended protocol with binary types;
statement cache; streaming with `query_stream`; `COPY` in and out;
`LISTEN/NOTIFY`; pipelining; multi-host failover.

## Oracle

See [`relate-oracle`](https://github.com/shebogholo/relate-rs/blob/main/crates/relate-oracle/README.md). Oracle Database 19c,
21c and 23ai over TCP or TLS. Native Network Encryption is not supported; use
TLS.

## Failure behaviour

| Situation | What happens | Connection afterwards |
|---|---|---|
| Server rejects a statement | `Err` with the native code; protocol recovery completed | `Ready` |
| Call exceeds its timeout | Statement cancelled on the server, `ErrorKind::Timeout` | `Ready`, or `Closed` if recovery exceeds `recovery_timeout` |
| Caller drops the future | Nothing more is read | `NeedsRecovery`; recovered by the next call or the pool |
| Transaction dropped without commit | Rollback queued | `NeedsRecovery`; rolled back before the next statement |
| Network failure or protocol violation | `ErrorKind::ConnectionLost` / `Protocol` | `Closed` |
| `COMMIT` of a failed transaction | `Err`: nothing was committed | `Ready` |

`Error::is_retryable()` is conservative: it is true only for serialization
failures, deadlocks, and failures that happened before the request could reach
the server.

## Security

- TLS is on by default for remote hosts, with certificate and host name
  verification (`TlsMode::VerifyFull`). Local hosts default to
  `TlsMode::Prefer`. The mode that skips verification is named
  `TlsMode::Insecure`.
- Passwords are held in `Secret`, wiped on drop and printed as `***`. The
  driver's own copies made during authentication (protocol messages, SCRAM
  keys, MD5 digests in hex) are wiped after use. Copies outside the driver's
  control are not: TLS library buffers, kernel socket buffers, and any
  `String` your code builds before calling `Config::password`.
- SQL text is logged only with `log_statements` enabled; bind values are never
  logged. Server error messages are logged as received and can contain data
  values.
- "No native client library" is the precise claim: TLS uses `rustls` with the
  `ring` provider, which contains C and assembly. A build without TLS is pure
  Rust.

Report vulnerabilities as described in [SECURITY.md](https://github.com/shebogholo/relate-rs/blob/main/SECURITY.md).

## Minimum Rust version

Rust 1.85 (edition 2024). Raised only in minor releases.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/shebogholo/relate-rs/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/shebogholo/relate-rs/blob/main/LICENSE-MIT) at your option. See [NOTICE](https://github.com/shebogholo/relate-rs/blob/main/NOTICE).

Not affiliated with Oracle Corporation or the PostgreSQL Global Development
Group. Oracle is a registered trademark of Oracle and/or its affiliates.
PostgreSQL is a registered trademark of the PostgreSQL Community Association.
