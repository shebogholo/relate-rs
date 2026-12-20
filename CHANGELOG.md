# Changelog

This file records notable changes. It follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases use
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.3.0] - 2026-12-21

### Added

- Oracle: bind object types, `VARRAY`s and nested tables as IN, OUT
  (`OutObject`) and IN OUT parameters, and in `execute_many`.
- Oracle: bind and decode PL/SQL records, `%ROWTYPE` and associative arrays
  indexed by `PLS_INTEGER` or `VARCHAR2`.
- Oracle: object subtypes decode as their actual type and can be bound where
  the supertype is expected.
- Oracle: `Connection::read_xml` and `decode_object` read XMLTYPE values
  stored in a LOB, bounded by `max_value_size`.

### Fixed

- Oracle: empty text inside an object value is encoded as NULL, matching how
  Oracle stores it.
- Oracle: looking up object type metadata no longer overwrites the busy and
  cancel state of the call that triggered it.

## [0.2.0] - 2026-12-20

### Fixed

- Oracle: `Connection::close` rolled back nothing before logoff, so Oracle
  committed uncommitted work; it now rolls back first and drops the socket if
  that fails.
- Oracle: a stale or copied `RefCursor` could fetch another cursor's rows;
  cursors are now tied to their connection and session and used once.
- Oracle: crafted JSON values could make the decoder use exponential time and
  memory; decoding is bounded by the input size.
- Oracle: wide rows and LOB reads are parsed in linear time and bounded; a
  surrogate pair split across LOB reads is kept intact.
- Oracle: errors after a request was sent, and cancelled PL/SQL calls, report
  an unknown outcome; ORA-12572/12573 notifications close the connection; DRCP
  release closes cached cursors; out-bind flush requests are answered;
  triggers using `:new`/`:old` can be created; a 12c verifier with an 11g
  session key is refused; a TLS mode on a plain `tcp` address is a config
  error.

- PostgreSQL pipelines with the statement cache disabled ran every item with
  the last item's SQL. Each item now gets its own statement.
- PostgreSQL SCRAM accepted `AuthenticationOk` without the server's proof, and
  `channel_binding=require` could be bypassed. Both are now refused, and a
  cleartext password is sent only to a verified TLS server.
- Pooled connections kept session state (role, settings, advisory locks,
  `LISTEN`, temporary tables) between borrowers. The pool now resets every
  connection on checkin.
- `statement_timeout` now covers every PostgreSQL operation, including
  `COMMIT`, COPY and stream fetches.
- A malicious server can no longer force a large allocation before
  authentication; the default message limit is 256 MiB.
- A failed encode no longer leaves a partial message in the write buffer.
- `Decimal` keeps its scale (`10.50` stays `10.50`).
- The PostgreSQL cancel key is no longer shown by `Debug`.
- Oracle: selecting a JSON, VECTOR, REF CURSOR, object or XMLTYPE column no
  longer closes the connection.
- Oracle: a PBKDF2 iteration count from the server is bounded before key
  derivation, and response, row and value sizes are limited by
  `max_message_size` and `max_value_size`.
- Oracle: large values that arrive over many packets parse in linear time
  (a 16 MiB CLOB fetched inline went from about 1.5 s to under 0.1 s).
- Oracle: cursors of calls abandoned by a timeout or a dropped future are
  closed instead of leaking until ORA-01000.
- Oracle: a rollback deferred from a dropped transaction is retried if it is
  itself interrupted.
- Oracle: PL/SQL blocks are no longer retried automatically after ORA-04068.
- Oracle: ORA-02396 and ORA-25408 mark the session as lost.

### Added

- Oracle: binding JSON (`serde_json::Value`, OSON encoder) and VECTOR values
  (`Vec<f32>`, `Vec<f64>`, `Vec<i8>`, `Vector`), sparse vectors
  (`SparseVector`), BFILE reading, proxy authentication (`user[target]`),
  `execute_many` with `RETURNING INTO`, scrollable cursors
  (`query_scrollable`), XMLTYPE as `String`, and read-only decoding of object
  types, VARRAYs and nested tables (`ObjectImage`, `decode_object`).

- `Error::is_outcome_unknown()`.
- `SessionReset` and `PoolBuilder::reset_on_checkin`.
- Oracle: REF CURSOR OUT binds and columns (`RefCursor`,
  `Connection::fetch_cursor`), implicit results, DML `RETURNING INTO`, array
  DML with per-row counts and batch errors (`execute_many`), LOB locators and
  streaming (`lob_locators()`, `Lob`, `read_clob`, `write_blob`, ...), LOB OUT
  binds, JSON decoding to `serde_json::Value`, VECTOR decoding, `uuid` for
  `RAW(16)`, DRCP connection class and purity with session release, and a
  configurable session reset on pool checkin.

### Changed

- Changing `client_encoding` away from UTF8 closes the connection.
- Oracle: plain TCP to a remote host is refused unless `tls=disable` or
  `allow_plaintext` opts in; use `tcps`.
- Oracle: the 11g SHA-1 password verifier is refused for remote hosts unless
  `allow_11g_verifier=true`.
- Oracle: a `Timestamp` with an offset now holds local wall-clock time in
  that offset and is converted to UTC on the wire; `chrono` and `time`
  values keep their offsets. Offsets that are not whole minutes are refused.
- Oracle: timeout errors report whether the outcome is unknown instead of
  claiming the statement was cancelled.
- Pool: every connection is reset when returned (`reset_on_checkin`, on by
  default); this adds one round trip per checkin.
- `Decimal` displays the scale it was created with (`10.50` stays `10.50`);
  equality and ordering are unchanged.
- Oracle API: `RefCursor` is no longer `Clone`; `close_cursor` returns
  `Result`; `OutValues::implicit_results()` is replaced by
  `take_implicit_results()`; `Vector` has a `Sparse` variant; `BatchOutcome`
  has a `returned` field and no longer implements `PartialEq`.

## [0.1.0] - 2026-12-20

### Added

- `relate-common`: error model with native codes and `ErrorKind`, connection
  state, `Secret`, exact `Decimal`, `Interval`, TLS setup, `PoolableConnection`.
- `relate-postgres`: PostgreSQL driver with SCRAM(-PLUS), TLS, binary types,
  statement cache, timeouts with server-side cancel, recovery after cancelled
  calls, transactions and savepoints, streaming, `COPY`, `LISTEN/NOTIFY`,
  pipelining and multi-host failover.
- `relate-pool`: pool with recovery on checkout, reset on checkin, health
  checks after idle time, lifetime with jitter, fair waiting and metrics hooks.
- `relate-oracle`: Oracle thin driver.
- `relate-rs`: facade crate imported as `relate`.

### Security

- Minimum Rust version is 1.88, required by the fixes for RUSTSEC-2026-0009
  (`time`) and RUSTSEC-2026-0385 (`ctutils`).

[Unreleased]: https://github.com/shebogholo/relate-rs/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/shebogholo/relate-rs/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/shebogholo/relate-rs/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/shebogholo/relate-rs/releases/tag/v0.1.0
