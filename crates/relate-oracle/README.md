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

CI tests the driver against Oracle Database 23ai Free only. Oracle 19c and 21c
use the same protocol paths and are expected to work, but are not tested. TCPS (TLS)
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
| `tls` | `verify-full` for `tcps` | `verify-full`, `verify-ca`, `require`, `insecure`; `disable` opts in to plain TCP for remote hosts |
| `allow_plaintext` | false | Same opt-in as `tls=disable`: allow plain TCP to a remote host |
| `allow_11g_verifier` | true for local hosts, false otherwise | Accept the legacy 11g SHA-1 password verifier |
| `session_reset` | `standard` | What the pool clears on checkin: `standard` or `none` (see Pooling) |
| `pool_connection_class`, `pool_purity` | none, default | DRCP class and purity (`new` or `self`); use with `server=pooled` |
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
the 12c password verifier; the server must prove it knows the verifier before
the connection is returned. The legacy 11g SHA-1 verifier is refused for
remote hosts unless `allow_11g_verifier=true`, because a server or attacker in
the middle could otherwise downgrade the exchange.

TLS is required for remote hosts. A `tcp` address to anything other than
`localhost`, `127.0.0.1` or `::1` is refused at connect unless you opt in with
`tls=disable` or `Config::allow_plaintext(true)`. Oracle cannot upgrade a plain
connection to TLS, so use `tcps` addresses.

## Types

| Oracle | Rust |
|---|---|
| `NUMBER`, `BINARY_INTEGER` | `Decimal` (exact), `i8`…`i128`, `u8`…`u128` (range-checked), `Float` (explicitly lossy), `rust_decimal::Decimal` (feature) |
| `BINARY_FLOAT`, `BINARY_DOUBLE` | `f32`, `f64` |
| `VARCHAR2`, `CHAR`, `LONG`, `CLOB` | `String`; `Lob` with `lob_locators()` |
| `NVARCHAR2`, `NCHAR`, `NCLOB` | `String` (decoded from AL16UTF16); bind with `NString` |
| `RAW`, `LONG RAW`, `BLOB` | `Vec<u8>`; `Lob` with `lob_locators()`; `uuid::Uuid` from `RAW(16)` (feature) |
| `JSON` (21c, 23ai) | `serde_json::Value` (feature `serde-json`), decoded and bound |
| `VECTOR` (23ai) | `Vec<f32>`, `Vec<f64>`, `Vec<i8>`, `Vector`, `SparseVector`, decoded and bound |
| `BFILE` | `Lob` (read-only): `bfile_exists`, `open_bfile`, `close_bfile`, `read_blob`, `bfile_name` |
| `REF CURSOR`, `CURSOR(...)` columns | `RefCursor`, read with `Connection::fetch_cursor` |
| `XMLTYPE` | `String` for XML sent as text; `Connection::read_xml` also reads XML stored in a LOB |
| Object types, `VARRAY`, nested tables, subtypes | `ObjectImage` decoded with `Connection::decode_object`; bound as `ObjectValue` or `OutObject` |
| PL/SQL records, `%ROWTYPE`, associative arrays | `ObjectValue` (`object`, `indexed`, `keyed`) bound in and out of PL/SQL |
| `DATE`, `TIMESTAMP` | `Timestamp`, `chrono::NaiveDateTime`, `time::PrimitiveDateTime` (features) |
| `TIMESTAMP WITH TIME ZONE` | `Timestamp` with offset or region, `chrono::DateTime<Utc/FixedOffset>`, `time::OffsetDateTime` |

A `Timestamp` with an offset holds local wall-clock time in that offset:
`Timestamp::new(2024, 1, 1, 0, 15, 0, 0).with_offset_minutes(-330)` is 05:45
UTC, and `Display` prints `2024-01-01 00:15:00.000000000 -05:30`. The driver
converts to UTC on the wire and back when reading. A value with a named time
zone region holds UTC fields and prints `UTC (region N)`. Offsets that are not
whole minutes are refused.
| `INTERVAL DAY TO SECOND`, `INTERVAL YEAR TO MONTH` | `Interval` |
| `BOOLEAN` (23ai) | `bool`; also from `NUMBER` 0/1 |
| `ROWID`, `UROWID` | `String` |
| anything | `Value` for dynamic code; `Option<T>` for NULL |

Conversions return an error instead of silently losing data. `NUMBER` does not
decode into `f64` unless you use `Float`. A JSON number becomes a
`serde_json` number only when that is exact; otherwise decoding fails. Out-of-range integers, truncated
values, and a `DATE` with a time of day decoded into `NaiveDate` are also
errors. Nanoseconds are preserved. The driver rejects `Decimal` values with
more than 40 significant digits when binding them.

## Batches, RETURNING and cursors

```rust,no_run
use relate_oracle::{Connection, Lob, Out, Param, RefCursor};

# async fn run(conn: &mut Connection) -> Result<(), relate_oracle::Error> {
let rows: [&[Param<'_>]; 2] = [&[&1, &"a"], &[&2, &"b"]];
let outcome = conn
    .execute_many("INSERT INTO items (id, label) VALUES (:1, :2)", &rows)
    .batch_errors(true)
    .await?;
for failed in &outcome.errors {
    eprintln!("row {} failed: {}", failed.offset, failed.error);
}

let created = conn
    .query("INSERT INTO items (id, label) VALUES (:1, :2) RETURNING id INTO :3", &[&3, &"c", &Out::number()])
    .await?;

let values = conn.call("BEGIN OPEN :1 FOR SELECT id FROM items; END;", &[&Out::cursor()]).await?;
let cursor: RefCursor = values.get(0)?;
let rows = conn.fetch_cursor(cursor).await?;

let row = conn.query_one("SELECT body FROM documents WHERE id = 1", &[]).lob_locators().await?;
let mut body: Lob = row.get(0)?;
let first_kilobyte = conn.read_clob(&mut body, 1, 1024).await?;
# let _ = (created, rows, first_kilobyte);
# Ok(())
# }
```

- `execute_many` sends every row in one round trip and reports a row count
  per row. Without `batch_errors(true)` it stops at the first failing row and
  returns that error with `row_offset`; rows before it stay in the open
  transaction. With it, every row is attempted and failures are listed in
  `BatchOutcome::errors`, ordered by row.
- `RETURNING ... INTO` returns one row per affected row; pass an `Out` for
  each returned value. `execute` returns the number of affected rows.
- `RefCursor` values come from REF CURSOR OUT binds, `CURSOR(...)` columns
  and implicit results (`OutValues::implicit_results`). `fetch_cursor` reads
  all rows and closes the cursor; `close_cursor` closes one you do not read.
- `lob_locators()` returns LOB columns as `Lob` locators. Read and write them
  in pieces with `read_clob`, `read_blob`, `write_clob`, `write_blob`,
  `trim_lob`, `lob_length`, or whole with `read_clob_to_end` and
  `read_blob_to_end`. Offsets start at 1 and CLOB amounts count characters.
  `Out::clob()` and `Out::blob()` return locators from PL/SQL; temporary LOBs
  stay allocated in the session until you pass them to `free_lob`.

## Objects, scrollable cursors and proxy users

- `row.get::<ObjectImage>(..)` keeps an object or collection column's image;
  `conn.decode_object(&image)` looks up the type in the data dictionary
  (cached per connection; call `clear_object_type_cache` after `ALTER TYPE`)
  and returns nested `ObjectValue`s. A value of a subtype decodes as that
  subtype, with its own type name and attributes. XMLTYPE values stored in a
  LOB are read in full, bounded by `max_value_size`.
- Bind objects and collections with `ObjectValue::object`, `collection`,
  `indexed` (associative arrays indexed by `PLS_INTEGER`) and `keyed`
  (indexed by `VARCHAR2`). Type names are `OWNER.TYPE`,
  `OWNER.PACKAGE.TYPE` for PL/SQL records and collections, or
  `OWNER.TABLE%ROWTYPE`. Use `OutObject::new(type)` for OUT binds and
  `InOut::new(&value, 0)` for IN OUT binds, then decode the returned
  `ObjectImage`. A subtype value can be bound where its supertype is expected,
  at the top level or as a collection element.

  ```rust,no_run
  # use relate_oracle::{Connection, ObjectImage, ObjectValue, OutObject};
  # async fn run(conn: &mut Connection) -> Result<(), relate_oracle::Error> {
  let point = ObjectValue::object("APP.POINT", vec![("X", ObjectValue::Number(1.into()))]);
  let out = OutObject::new("APP.POINT");
  let values = conn.call("begin :2 := app.move(:1); end;", &[&point, &out]).await?;
  let moved = conn.decode_object(&values.get::<ObjectImage>(1)?).await?;
  # let _ = moved;
  # Ok(())
  # }
  ```

- Not supported, returned as `ErrorKind::Unsupported` with the connection
  still `Ready`: an embedded (non-collection) attribute holding a subtype
  value, binding a non-null `XMLTYPE` attribute, and associative arrays with
  other key types.
- `conn.query_scrollable(sql, params)` returns a `ScrollableCursor` with
  `first`, `last`, `next`, `prior`, `absolute` and `relative`. Each move is
  one round trip and returns `None` before the first or past the last row.
  Queries with LOB, JSON or VECTOR columns are refused.
- Proxy authentication: `app[target]` as the user name, or
  `Config::proxy_user("TARGET")`, authenticates as `app` and opens the session
  as `target` (`ALTER USER target GRANT CONNECT THROUGH app`).

## Pooling

`relate-pool` calls `reset()` on every checkin. With `session_reset=standard`
(the default) one round trip rolls back, reinitialises PL/SQL package state,
clears application contexts, the client identifier, module, action and client
info, and restores `CURRENT_SCHEMA` and the session time zone. It does not
reset other `ALTER SESSION` settings (NLS, optimizer), enabled roles, or rows
in global temporary tables declared `ON COMMIT PRESERVE ROWS`. If a context
cannot be cleared (for example one only its trusted package may change), the
reset fails and the pool discards the session instead of lending it out.
`session_reset=none` only rolls back.

With DRCP (`server=pooled`, `pool_connection_class`), pooled connections
default to purity `SELF` and standalone ones to `NEW`. On checkin the session
is reset and then released to the server pool; the statement cache is cleared
because the next call may attach to a different server session.

## Failure behavior

| Operation | Server error | Timeout | Future dropped | Connection lost |
|---|---|---|---|---|
| `query`, `query_one`, `query_opt`, `execute` (and `_named`) | `Err` with `ORA-nnnnn`, message, position; connection `Ready` | Break sent, reset completed; `ErrorKind::Timeout`; `Ready` after recovery, else `Closed` | `NeedsRecovery`; next call drains or breaks and resets | `ConnectionLost`; `Closed` |
| Error part-way through a fetch | `Err`; rows already fetched are discarded; `Ready` | As above | As above | As above |
| `call` (PL/SQL with `Out`/`InOut`) | `Err`; OUT values not returned; `Ready` | As above | As above | As above |
| `execute_many` | Without batch errors: `Err` with `row_offset`; with them: errors per row | As above | As above | As above |
| `fetch_cursor`, LOB operations | `Err`; `Ready` | As above | As above | As above |
| `begin`, `commit`, `rollback` | `Err`; `begin` refuses if uncommitted work exists | As above | Dropped `Transaction` is rolled back before the next statement | As above |
| `ping` | `Err` | As above | As above | As above |
| `close` | Logged; socket closed | Bounded by `recovery_timeout` | Socket closed | Socket closed |

Statements invalidated by the server (ORA-01003, ORA-04068, changed column
types) are parsed again once, automatically. PL/SQL blocks are never retried:
ORA-04068 is returned so the caller decides, because the block may already
have run part of its work.

A timeout error says whether the outcome is known. `is_outcome_unknown()` is
false when the request was never sent or the server confirmed the cancel
(ORA-01013), and true otherwise: the statement, including a `COMMIT`, may
have completed. `is_retryable()` is true only for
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
- Not yet supported: DRCP session tagging and token authentication (IAM,
  Entra ID). Objects have the limits listed under "Objects, scrollable cursors
  and proxy users".
- `execute_many` with `RETURNING INTO` returns values per row in
  `BatchOutcome::returned`.

Protocol knowledge comes from python-oracledb thin mode; see `NOTICE`.

The `chrono` crate is unmaintained (RUSTSEC-2026-0543). The `chrono` feature
remains for existing code; prefer the `time` feature in new code.
