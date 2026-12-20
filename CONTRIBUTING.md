# Contributing

## Before you start

Please open an issue before starting anything larger than a small fix so we can
discuss the design first. If you add a dependency, explain why it is needed in
the pull request.

## Local checks

```sh
scripts/test-databases.sh up      # PostgreSQL (plain and TLS) and Oracle in Docker
cargo fmt --all --check
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo test --workspace --all-features
scripts/test-databases.sh down
```

Integration tests need the databases and fail when they are unreachable. Set
`RELATE_ALLOW_SKIP=1` to skip them instead.

## Rules

- `#![forbid(unsafe_code)]` everywhere.
- Decoders never panic: every length read from the server is bounded and
  every slice access is checked.
- Every public operation documents what happens on timeout, cancellation and
  connection loss.
- Tests are named `should_<outcome>_when_<condition>` and follow
  Arrange-Act-Assert.
- Oracle protocol knowledge comes only from python-oracledb and node-oracledb
  thin mode, oracle-rs, public Oracle documentation, and traffic captured from
  your own test databases. Never from decompiled Oracle drivers.
