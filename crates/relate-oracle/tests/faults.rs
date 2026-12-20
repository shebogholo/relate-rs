#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use relate_common::{ConnectionState, ErrorKind};
use relate_oracle::{Address, Config, Protocol};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Default)]
struct Faults {
    chunk_size: Option<usize>,
    cut_after_server_bytes: Option<usize>,
    kill: Arc<AtomicBool>,
}

struct Proxy {
    address: SocketAddr,
    faults: Faults,
}

impl Proxy {
    async fn start(target: SocketAddr, faults: Faults) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let shared = faults.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let faults = shared.clone();
                tokio::spawn(async move {
                    if let Ok(server) = TcpStream::connect(target).await {
                        relay(client, server, faults).await;
                    }
                });
            }
        });
        Self { address, faults }
    }

    fn config(&self, base: &Config) -> Config {
        let mut config = base.clone();
        let mut fresh = Config::new()
            .address(Address {
                host: self.address.ip().to_string(),
                port: self.address.port(),
                protocol: Protocol::Tcp,
            })
            .user(base.get_user())
            .service_name(base.get_service_name().unwrap_or_default());
        std::mem::swap(&mut config, &mut fresh);
        config.password(common_password())
    }

    fn kill(&self) {
        self.faults.kill.store(true, Ordering::SeqCst);
    }
}

fn common_password() -> String {
    std::env::var("RELATE_ORACLE_PASSWORD").unwrap_or_else(|_| "relate".to_owned())
}

async fn relay(client: TcpStream, server: TcpStream, faults: Faults) {
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let kill = faults.kill.clone();
    let upstream = tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        while let Ok(read) = client_read.read(&mut buf).await {
            if read == 0 || server_write.write_all(&buf[..read]).await.is_err() {
                break;
            }
        }
    });
    let sent = Arc::new(AtomicUsize::new(0));
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let read = tokio::select! {
            result = server_read.read(&mut buf) => match result { Ok(0) | Err(_) => break, Ok(read) => read },
            () = tokio::time::sleep(Duration::from_millis(20)) => {
                if kill.load(Ordering::SeqCst) { break; }
                continue;
            }
        };
        if kill.load(Ordering::SeqCst) {
            break;
        }
        let total = sent.fetch_add(read, Ordering::SeqCst) + read;
        if faults
            .cut_after_server_bytes
            .is_some_and(|limit| total > limit)
        {
            break;
        }
        let chunk = faults.chunk_size.unwrap_or(read).max(1);
        let mut failed = false;
        for piece in buf[..read].chunks(chunk) {
            if client_write.write_all(piece).await.is_err() {
                failed = true;
                break;
            }
            client_write.flush().await.ok();
        }
        if failed {
            break;
        }
    }
    upstream.abort();
}

async fn target() -> Option<SocketAddr> {
    let config = common::config();
    let address = config.get_addresses().first()?.clone();
    let resolved = tokio::net::lookup_host((address.host.as_str(), address.port))
        .await
        .ok()?
        .next()?;
    TcpStream::connect(resolved).await.ok().map(|_| resolved)
}

#[tokio::test]
async fn should_parseCorrectly_when_serverBytesArriveInTinyChunks() {
    let Some(target) = target().await else { return };
    let proxy = Proxy::start(
        target,
        Faults {
            chunk_size: Some(3),
            ..Faults::default()
        },
    )
    .await;
    let Some(mut conn) = common::connect_with(proxy.config(&common::config()).array_size(50)).await
    else {
        return;
    };

    let rows = conn
        .query(
            "select level, rpad('v', mod(level, 300), 'w') from dual connect by level <= 2000",
            &[],
        )
        .await
        .unwrap();
    let error = conn
        .query("select * from no_such_table_xyz", &[])
        .await
        .unwrap_err();

    assert_eq!(rows.len(), 2000);
    assert_eq!(rows[1999].get::<String>(1).unwrap().len(), 2000 % 300);
    assert_eq!(error.code(), Some("ORA-00942"));
    assert_eq!(
        conn.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn should_reportConnectionLost_when_connectionCutMidResponse() {
    let Some(target) = target().await else { return };
    let Some(mut probe) = common::connect().await else {
        return;
    };
    probe.ping().await.unwrap();
    let handshake_budget = 64 * 1024;
    let proxy = Proxy::start(
        target,
        Faults {
            cut_after_server_bytes: Some(handshake_budget),
            ..Faults::default()
        },
    )
    .await;
    let Some(mut conn) = common::connect_with(proxy.config(&common::config())).await else {
        return;
    };

    let error = conn
        .query(
            "select level, rpad('x', 1000, 'y') from dual connect by level <= 100000",
            &[],
        )
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::ConnectionLost, "{error:?}");
    assert!(!error.is_connection_usable());
    assert_eq!(conn.state(), ConnectionState::Closed);
    let next = conn.query("select 1 from dual", &[]).await.unwrap_err();
    assert_eq!(next.kind(), ErrorKind::ConnectionLost);
}

#[tokio::test]
async fn should_reportConnectionLost_when_serverGoesAwayBetweenCalls() {
    let Some(target) = target().await else { return };
    let proxy = Proxy::start(target, Faults::default()).await;
    let Some(mut conn) = common::connect_with(proxy.config(&common::config())).await else {
        return;
    };
    conn.query("select 1 from dual", &[]).await.unwrap();

    proxy.kill();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let error = conn.query("select 1 from dual", &[]).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::ConnectionLost, "{error:?}");
    assert_eq!(conn.state(), ConnectionState::Closed);
}

#[tokio::test]
async fn should_closeConnection_when_recoveryHitsDeadConnection() {
    let Some(target) = target().await else { return };
    let proxy = Proxy::start(target, Faults::default()).await;
    let config = proxy
        .config(&common::config())
        .recovery_timeout(Duration::from_secs(1));
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };

    let abandoned = tokio::time::timeout(
        Duration::from_millis(200),
        conn.query("select count(*) from (select level from dual connect by level <= 3000), (select level from dual connect by level <= 3000), (select level from dual connect by level <= 300)", &[]),
    )
    .await;
    proxy.kill();

    assert!(abandoned.is_err());
    let error = conn.query("select 1 from dual", &[]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionLost, "{error:?}");
    assert_eq!(conn.state(), ConnectionState::Closed);
}
