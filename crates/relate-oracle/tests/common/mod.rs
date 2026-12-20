#![allow(dead_code, clippy::panic)]

use relate_oracle::{Config, Connection};

const DEFAULT_URL: &str = "oracle://relate:relate@localhost:51521/FREEPDB1";

pub fn config() -> Config {
    let url = std::env::var("RELATE_ORACLE_URL").unwrap_or_else(|_| DEFAULT_URL.to_owned());
    url.parse()
        .expect("RELATE_ORACLE_URL is a valid connection string")
}

pub async fn connect() -> Option<Connection> {
    connect_with(config()).await
}

pub async fn connect_with(config: Config) -> Option<Connection> {
    match Connection::connect(config).await {
        Ok(connection) => Some(connection),
        Err(error) if is_unreachable(&error) && std::env::var("RELATE_ALLOW_SKIP").is_ok() => {
            eprintln!("skipping: Oracle test server is unreachable ({error})");
            None
        }
        Err(error) => panic!(
            "Oracle is required for integration tests (set RELATE_ALLOW_SKIP=1 to skip): {error:?}"
        ),
    }
}

fn is_unreachable(error: &relate_common::Error) -> bool {
    use std::error::Error as _;
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            );
        }
        source = cause.source();
    }
    false
}

pub fn unique_name(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or_default();
    let sequence = NEXT_NAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{prefix}_{}_{nanos}_{sequence}", std::process::id())
}

static NEXT_NAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn is_at_least(conn: &Connection, major: u8, feature: &str) -> bool {
    let is_supported = conn
        .server_version()
        .is_some_and(|version| version.major >= major);
    if !is_supported {
        eprintln!("skipping: {feature} needs Oracle Database {major} or later");
    }
    is_supported
}
