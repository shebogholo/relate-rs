# Benchmarks

These benchmarks compare `relate-postgres` with `tokio-postgres` using the same
server and machine. After one warm-up run, we take the best result from five
runs.

```sh
scripts/test-databases.sh up
cd benches && cargo run --release
```

## Results

2026-12-20, Apple Silicon (arm64), PostgreSQL 17 in Docker on the same host,
Rust 1.98, release build.

| Benchmark | relate | tokio-postgres | Ratio |
|---|---|---|---|
| Prepared round trip (`SELECT $1::int4 + 1`, 20,000 calls) | 5,214/s | 4,833/s | 1.08 |
| Fetch 500,000 rows (int, text, numeric) | 2,202,089 rows/s | 2,223,133 rows/s | 0.99 |

Both results meet REL-31's target of staying within 10% of tokio-postgres.
Docker networking on macOS accounts for much of the round-trip time; use Linux
when comparing absolute figures.
