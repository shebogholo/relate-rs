# relate-pool

A connection pool for the relate drivers. On checkout, it recovers connections
that need it. On checkin, it rolls back open transactions and discards closed
connections. Idle connections are checked once they have been unused for
`health_check_after` (30 seconds by default).

```rust,no_run
use std::time::Duration;

use relate_pool::Pool;
use relate_postgres::{Config, Connection};

# async fn run() -> Result<(), relate_common::Error> {
let config: Config = "postgres://app:secret@localhost/shop".parse()?;
let pool = Pool::<Connection>::builder(config)
    .max_size(20)
    .min_idle(2)
    .acquire_timeout(Duration::from_secs(3))
    .build()?;
let mut conn = pool.acquire().await?;
conn.execute("UPDATE stock SET qty = qty - 1 WHERE id = $1", &[&7i64]).await?;
# Ok(())
# }
```

| Setting | Default |
|---|---|
| `max_size` | 10 |
| `min_idle` | 0 |
| `acquire_timeout` | 30 s |
| `idle_timeout` | 10 min |
| `max_lifetime` | 30 min, minus up to 10% random jitter |
| `health_check_after` | 30 s |
| `recovery_timeout` | 5 s |

Requests are served in arrival order. `acquire` returns
`ErrorKind::PoolTimedOut` after `acquire_timeout`, or `ErrorKind::PoolClosed`
after the pool has been closed. You can implement `PoolMetrics` to track waits,
timeouts, connections, recoveries and discarded connections.
