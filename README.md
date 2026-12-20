# relate

Async Rust drivers for PostgreSQL and Oracle Database. They speak the database
protocols directly, so you do not need libpq or Oracle Instant Client.

Error handling and connection recovery are central to the design:

- Server errors retain their native details. PostgreSQL errors include the
  SQLSTATE, message, detail, hint, constraint, table and column; Oracle errors
  include the `ORA-nnnnn` code and message. `ErrorKind` provides a common
  classification for errors such as unique violations and deadlocks.
- After a statement error, the driver finishes the protocol exchange before
  accepting another statement on the connection.
- Each connection is `Ready`, `NeedsRecovery` or `Closed`.
- Timeouts cancel work on the server using PostgreSQL CancelRequest or Oracle
  break/reset, then recover the connection.
- Dropping a future leaves the connection `NeedsRecovery`. The next call or the
  pool recovers it within a deadline, or closes it.
- `numeric` and `NUMBER` decode exactly into `Decimal` or range-checked
  integers. Values that do not fit return an error instead of being rounded.
- Dropping a transaction without committing rolls it back before the connection
  can be used again.
- The crates forbid unsafe code, verify TLS certificates for remote hosts by
  default, wipe passwords after use and hide them in debug output.

## Crates

| Crate | What it is |
|---|---|
| `relate-rs` (imported as `relate`) | The one dependency most users add |
| `relate-postgres` | PostgreSQL driver |
| `relate-oracle` | Oracle driver (TNS/TTC thin protocol) |
| `relate-pool` | Pool that follows each connection's recovery state |
| `relate-common` | Shared errors, types, TLS and traits |

## PostgreSQL

```toml
[dependencies]
relate-rs = { version = "0.1", features = ["postgres", "pool", "time"] }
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

The driver supports PostgreSQL 14 and later, protocol 3.0 and 3.2, TCP, TLS
(including direct TLS on PostgreSQL 17+) and Unix sockets. It also includes
SCRAM-SHA-256 and SCRAM-SHA-256-PLUS with channel binding, binary types,
statement caching, streaming with `query_stream`, `COPY`, `LISTEN/NOTIFY`,
pipelining and multi-host failover.

## Oracle

The Oracle driver supports TCP and TLS. CI tests it against Oracle Database
23ai Free; earlier versions are expected to work but are not tested. See [`relate-oracle`](https://github.com/shebogholo/relate-rs/blob/main/crates/relate-oracle/README.md)
for connection options, supported types and current limits. Native Network
Encryption is not supported; use TLS.

## Failure behaviour

| Situation | What happens | Connection afterwards |
|---|---|---|
| Server rejects a statement | `Err` with the native code; protocol recovery completed | `Ready` |
| Call exceeds its timeout | Cancel sent to the server, `ErrorKind::Timeout`. `is_outcome_unknown()` is true unless the server confirmed the cancel | `Ready`, or `Closed` if recovery exceeds `recovery_timeout` |
| Caller drops the future | Nothing more is read | `NeedsRecovery`; recovered by the next call or the pool |
| Transaction dropped without commit | Rollback queued | `NeedsRecovery`; rolled back before the next statement |
| Network failure or protocol violation | `ErrorKind::ConnectionLost` / `Protocol`; `is_outcome_unknown()` is true if the request may have reached the server | `Closed` |
| `COMMIT` of a failed transaction | `Err`: nothing was committed | `Ready` |

Before retrying a write, check `Error::is_outcome_unknown()`: when it is true,
the statement (or `COMMIT`) may have taken effect. `Error::is_retryable()` is conservative: it is true only for serialization
failures, deadlocks, and failures that happened before the request could reach
the server.

## Pooled sessions

`relate-pool` resets every connection when it is returned (`reset_on_checkin`,
on by default), so one borrower's session state never reaches the next. On
PostgreSQL the default reset (`SessionReset::Standard`) closes cursors, resets
the session user and every setting, stops listening, releases advisory locks
and drops temporary tables, but keeps prepared statements.
`SessionReset::DiscardAll` runs `DISCARD ALL`; `SessionReset::None` only rolls
back an open transaction.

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
- TLS uses `rustls` with the `ring` provider, which contains C and assembly.
  Building without TLS gives you a pure-Rust driver.

Please report vulnerabilities using the process in [SECURITY.md](https://github.com/shebogholo/relate-rs/blob/main/SECURITY.md).

## Status

Version 0.2. Every change runs this suite in CI:

- integration tests against real servers: PostgreSQL 14 to 19 and Oracle
  23ai Free, plus Oracle TLS through a TLS terminator
- fault injection (connections cut mid-response, stalled servers, one byte
  at a time) and malicious-server tests for authentication
- fuzzing of every protocol and value decoder
- unit tests on Linux, macOS and Windows; `cargo deny` and `cargo audit`

Before 0.2 the project also passed:

- two independent adversarial reviews of the protocol code, whose findings
  were fixed with regression tests
- a two-hour PostgreSQL soak: 10 million pooled calls with random timeouts,
  dropped futures, abandoned transactions, half-read streams, COPY and
  failing pipelines, with no leaked sessions and flat memory
- a 30-minute Oracle soak: 71,000 pooled calls with random timeouts,
  dropped futures, server errors and abandoned transactions, with the same
  results

What this testing cannot replace, and what 1.0 waits for: a security review
by people outside the project, a 24-hour soak per release, and three months
of use in at least one production system. Evaluate relate in staging with
your own failure drills before trusting it with critical data.

## Platforms

Linux, macOS and Windows. Unit tests run on all three; integration tests run
on Linux in CI and on macOS during development. Unix sockets are available on
Unix only.

## Minimum Rust version

Rust 1.88 (edition 2024). Raised only in minor releases, or when a security
fix in a dependency requires it.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/shebogholo/relate-rs/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/shebogholo/relate-rs/blob/main/LICENSE-MIT) at your option. See [NOTICE](https://github.com/shebogholo/relate-rs/blob/main/NOTICE).

Not affiliated with Oracle Corporation or the PostgreSQL Global Development
Group. Oracle is a registered trademark of Oracle and/or its affiliates.
PostgreSQL is a registered trademark of the PostgreSQL Community Association.
