# Benchmarks

Compares `relate-postgres` with `tokio-postgres` on the same server and
machine. Each figure is the best of five runs after a warm-up run.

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

Requirement REL-31 (within 10 % of tokio-postgres) is met. Round-trip numbers
are dominated by Docker networking on macOS; run on Linux for absolute
figures.
