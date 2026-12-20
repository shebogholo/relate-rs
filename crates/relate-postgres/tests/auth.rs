#![allow(non_snake_case, clippy::unwrap_used, clippy::panic)]

use relate_postgres::{Config, Connection, ErrorKind};

fn config(variable: &str, default: &str) -> Config {
    std::env::var(variable)
        .unwrap_or_else(|_| default.to_owned())
        .parse()
        .unwrap()
}

fn password_server() -> Config {
    config(
        "RELATE_POSTGRES_PASSWORD_URL",
        "postgres://relate:relate@localhost:55433/relate?sslmode=disable",
    )
}

async fn require(result: Result<Connection, relate_postgres::Error>) -> Option<Connection> {
    match result {
        Ok(connection) => Some(connection),
        Err(error)
            if error.kind() == ErrorKind::Connect && std::env::var("RELATE_ALLOW_SKIP").is_ok() =>
        {
            None
        }
        Err(error) => {
            panic!("authentication test server unavailable or rejected the login: {error}")
        }
    }
}

#[tokio::test]
async fn should_refuseCleartextPassword_when_connectionIsNotEncrypted() {
    let error = Connection::connect(password_server()).await.unwrap_err();

    if error.kind() == ErrorKind::Connect && std::env::var("RELATE_ALLOW_SKIP").is_ok() {
        return;
    }
    assert_eq!(error.kind(), ErrorKind::Authentication);
    assert!(error.to_string().contains("cleartext"));
}

#[tokio::test]
async fn should_sendCleartextPassword_when_explicitlyAllowed() {
    let Some(mut conn) =
        require(Connection::connect(password_server().allow_cleartext_over_plain(true)).await)
            .await
    else {
        return;
    };

    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[cfg(feature = "md5")]
#[tokio::test]
async fn should_authenticate_when_serverUsesMd5() {
    let md5 = config(
        "RELATE_POSTGRES_MD5_URL",
        "postgres://relate:relate@localhost:55434/relate?sslmode=disable",
    );

    let Some(mut conn) = require(Connection::connect(md5).await).await else {
        return;
    };

    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[cfg(not(feature = "md5"))]
#[tokio::test]
async fn should_refuseMd5_when_featureDisabled() {
    let md5 = config(
        "RELATE_POSTGRES_MD5_URL",
        "postgres://relate:relate@localhost:55434/relate?sslmode=disable",
    );

    let error = Connection::connect(md5).await.unwrap_err();

    if error.kind() == ErrorKind::Connect && std::env::var("RELATE_ALLOW_SKIP").is_ok() {
        return;
    }
    assert_eq!(error.kind(), ErrorKind::Authentication);
}
