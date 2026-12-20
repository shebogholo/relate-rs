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

### Added

- `Error::is_outcome_unknown()`.
- `SessionReset` and `PoolBuilder::reset_on_checkin`.

### Changed

- Changing `client_encoding` away from UTF8 closes the connection.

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
