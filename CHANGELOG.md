# Changelog

This file records notable changes. It follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases use
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed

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

[Unreleased]: https://github.com/shebogholo/relate-rs/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/shebogholo/relate-rs/releases/tag/v0.1.0
