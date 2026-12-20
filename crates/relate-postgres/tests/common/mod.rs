#![allow(
    dead_code,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

pub mod proxy;

use relate_postgres::{Config, Connection};

const DEFAULT_URL: &str = "postgres://relate:relate@localhost:55417/relate?sslmode=disable";

pub fn config() -> Config {
    let url = std::env::var("RELATE_POSTGRES_URL").unwrap_or_else(|_| DEFAULT_URL.to_owned());
    url.parse()
        .expect("RELATE_POSTGRES_URL must be a valid PostgreSQL URL")
}

pub async fn connect_with(config: Config) -> Option<Connection> {
    match Connection::connect(config).await {
        Ok(connection) => Some(connection),
        Err(error) if std::env::var("RELATE_ALLOW_SKIP").is_ok() => {
            eprintln!("skipping: PostgreSQL is not reachable ({error})");
            None
        }
        Err(error) => panic!(
            "PostgreSQL is required for integration tests (set RELATE_ALLOW_SKIP=1 to skip): {error}"
        ),
    }
}

pub async fn connect() -> Option<Connection> {
    connect_with(config()).await
}

pub fn unique_name(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    format!(
        "{prefix}_{}_{}_{}",
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}
