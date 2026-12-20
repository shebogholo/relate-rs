#![allow(non_snake_case, clippy::unwrap_used, clippy::panic)]
#![cfg(feature = "tls")]

use std::path::PathBuf;

use relate_postgres::{ChannelBinding, Config, Connection, ErrorKind, TlsConfig, TlsMode};

const DEFAULT_TLS_URL: &str = "postgres://relate:relate@localhost:55432/relate";

fn certs_dir() -> PathBuf {
    std::env::var("RELATE_TEST_CERTS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-certs")
        })
}

fn tls_config(root: &str, mode: TlsMode) -> Option<Config> {
    let dir = certs_dir();
    if !dir.join(root).exists() {
        if std::env::var("RELATE_ALLOW_SKIP").is_ok() {
            eprintln!("skipping: test certificates not found in {}", dir.display());
            return None;
        }
        panic!(
            "test certificates missing in {}; run scripts/make-test-certs.sh",
            dir.display()
        );
    }
    let url =
        std::env::var("RELATE_POSTGRES_TLS_URL").unwrap_or_else(|_| DEFAULT_TLS_URL.to_owned());
    let config: Config = url.parse().unwrap();
    Some(config.tls(TlsConfig {
        mode: Some(mode),
        root_certificates: Some(dir.join(root)),
        ..TlsConfig::default()
    }))
}

#[tokio::test]
async fn should_connectWithChannelBinding_when_certificateVerified() {
    let Some(config) = tls_config("ca.crt", TlsMode::VerifyFull) else {
        return;
    };

    let mut conn = Connection::connect(config.channel_binding(ChannelBinding::Require))
        .await
        .unwrap();
    let row = conn
        .query_one(
            "SELECT ssl, version FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[],
        )
        .await
        .unwrap();

    assert!(conn.is_tls());
    assert!(row.get::<bool>(0).unwrap());
    assert!(row.get::<String>(1).unwrap().starts_with("TLS"));
}

#[tokio::test]
async fn should_refuseServer_when_certificateNotTrusted() {
    let Some(config) = tls_config("other-ca.crt", TlsMode::VerifyFull) else {
        return;
    };

    let error = Connection::connect(config).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Tls);
}

#[tokio::test]
async fn should_connect_when_insecureModeSkipsVerification() {
    let Some(config) = tls_config("other-ca.crt", TlsMode::Insecure) else {
        return;
    };

    let mut conn = Connection::connect(config).await.unwrap();

    assert!(conn.is_tls());
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_refuseConnection_when_tlsRequiredButServerHasNone() {
    let url = std::env::var("RELATE_POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://relate:relate@localhost:55417/relate".to_owned());
    let config: Config = url.parse::<Config>().unwrap().tls_mode(TlsMode::Require);

    let error = Connection::connect(config).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Tls);
}

#[tokio::test]
async fn should_refuseConnection_when_channelBindingRequiredWithoutTls() {
    let url = std::env::var("RELATE_POSTGRES_URL").unwrap_or_else(|_| {
        "postgres://relate:relate@localhost:55417/relate?sslmode=disable".to_owned()
    });
    let config: Config = url
        .parse::<Config>()
        .unwrap()
        .channel_binding(ChannelBinding::Require);

    let error = Connection::connect(config).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Authentication);
}
