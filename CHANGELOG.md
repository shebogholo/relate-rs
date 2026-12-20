# Changelog

This file records notable changes. It follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases use
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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
