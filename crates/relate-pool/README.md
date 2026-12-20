# relate-pool

Connection pool for the relate drivers. It follows each connection's state:
connections that need recovery are recovered on checkout, open transactions are
rolled back on checkin, closed connections are discarded, and a health check runs
only after a connection has been idle for `health_check_after` (default 30 s).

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

Waiters are served first come, first served. `acquire` fails with
`ErrorKind::PoolTimedOut` after `acquire_timeout`, and with
`ErrorKind::PoolClosed` once `close` has been called. Implement `PoolMetrics`
to count waits, timeouts, connects, recoveries and discards.
