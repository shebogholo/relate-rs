#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg(feature = "tls")]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use relate_common::{ConnectionState, ErrorKind, TlsConfig, TlsMode};
use relate_oracle::{Config, Connection};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

fn oracle_target() -> String {
    let config = common::config();
    let address = config.get_addresses().first().cloned().unwrap();
    format!("{}:{}", address.host, address.port)
}
const SLOW_QUERY: &str = "select count(*) from (select level from dual connect by level <= 3000), \
     (select level from dual connect by level <= 3000), (select level from dual connect by level <= 300)";

fn certs_dir() -> PathBuf {
    std::env::var("RELATE_TEST_CERTS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/test-certs")
        })
}

#[allow(deprecated)]
fn acceptor() -> TlsAcceptor {
    let dir = certs_dir();
    let chain = CertificateDer::pem_file_iter(dir.join("server.crt"))
        .unwrap_or_else(|error| {
            panic!(
                "test certificates missing in {}: {error}; run scripts/make-test-certs.sh",
                dir.display()
            )
        })
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_file(dir.join("server.key")).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn start_tls_terminator() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = acceptor();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(client).await else {
                    return;
                };
                let Ok(mut server) = TcpStream::connect(oracle_target()).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut server).await;
            });
        }
    });
    port
}

fn service_name() -> String {
    std::env::var("RELATE_ORACLE_URL")
        .ok()
        .and_then(|url| url.rsplit('/').next().map(str::to_owned))
        .unwrap_or_else(|| "FREEPDB1".to_owned())
}

fn tcps_config(port: u16, root: &str, mode: TlsMode) -> Config {
    let config: Config = format!("relate/relate@tcps://localhost:{port}/{}", service_name())
        .parse()
        .unwrap();
    config.tls(TlsConfig {
        mode: Some(mode),
        root_certificates: Some(certs_dir().join(root)),
        ..TlsConfig::default()
    })
}

#[tokio::test]
async fn should_queryOverTls_when_certificateVerified() {
    let port = start_tls_terminator().await;

    let Some(mut conn) =
        common::connect_with(tcps_config(port, "ca.crt", TlsMode::VerifyFull)).await
    else {
        return;
    };
    let row = conn
        .query_one("select 41 + 1 from dual", &[])
        .await
        .unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 42);
}

#[tokio::test]
async fn should_keepConnection_when_serverErrorOverTls() {
    let port = start_tls_terminator().await;
    let Some(mut conn) =
        common::connect_with(tcps_config(port, "ca.crt", TlsMode::VerifyFull)).await
    else {
        return;
    };

    let error = conn
        .query("select * from no_such_table_relate", &[])
        .await
        .unwrap_err();
    let row = conn.query_one("select 1 from dual", &[]).await.unwrap();

    assert_eq!(error.code(), Some("ORA-00942"));
    assert_eq!(row.get::<i32>(0).unwrap(), 1);
}

#[tokio::test]
async fn should_recoverAfterTimeout_when_breakSentOverTls() {
    let port = start_tls_terminator().await;
    let Some(mut conn) =
        common::connect_with(tcps_config(port, "ca.crt", TlsMode::VerifyFull)).await
    else {
        return;
    };

    let error = conn
        .query(SLOW_QUERY, &[])
        .timeout(Duration::from_millis(500))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Timeout, "{error:?}");
    if error.is_connection_usable() {
        assert_eq!(conn.state(), ConnectionState::Ready);
        let row = conn
            .query_one("select 1 from dual", &[])
            .timeout(Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(row.get::<i32>(0).unwrap(), 1);
    } else {
        assert_eq!(conn.state(), ConnectionState::Closed);
    }
}

#[tokio::test]
async fn should_refuseServer_when_certificateNotTrusted() {
    let port = start_tls_terminator().await;

    let error = Connection::connect(tcps_config(port, "other-ca.crt", TlsMode::VerifyFull))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Tls, "{error:?}");
}

#[tokio::test]
async fn should_refuseServer_when_hostNameDoesNotMatch() {
    let port = start_tls_terminator().await;
    let mut config = tcps_config(port, "ca.crt", TlsMode::VerifyFull);
    config = config.tls(TlsConfig {
        mode: Some(TlsMode::VerifyFull),
        root_certificates: Some(certs_dir().join("ca.crt")),
        server_name: Some("db.example.com".to_owned()),
        ..TlsConfig::default()
    });

    let error = Connection::connect(config).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Tls, "{error:?}");
}
