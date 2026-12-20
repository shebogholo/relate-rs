#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use relate_postgres::{ChannelBinding, Config, Connection, ErrorKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const AUTH_OK: i32 = 0;
const AUTH_CLEARTEXT: i32 = 3;
const AUTH_SASL: i32 = 10;

#[derive(Clone, Copy)]
enum Script {
    SkipScramProof,
    TrustImmediately,
    AskCleartext,
}

fn authentication(code: i32, extra: &[u8]) -> Vec<u8> {
    let mut message = vec![b'R'];
    message.extend_from_slice(&(8 + extra.len() as i32).to_be_bytes());
    message.extend_from_slice(&code.to_be_bytes());
    message.extend_from_slice(extra);
    message
}

async fn read_startup(socket: &mut TcpStream) {
    let len = socket.read_i32().await.unwrap();
    let mut rest = vec![0u8; len as usize - 4];
    socket.read_exact(&mut rest).await.unwrap();
}

async fn read_message(socket: &mut TcpStream) -> Option<u8> {
    let tag = socket.read_u8().await.ok()?;
    let len = socket.read_i32().await.ok()?;
    let mut body = vec![0u8; len as usize - 4];
    socket.read_exact(&mut body).await.ok()?;
    Some(tag)
}

async fn serve(script: Script) -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_startup(&mut socket).await;
        let mut received = Vec::new();
        match script {
            Script::SkipScramProof => {
                socket
                    .write_all(&authentication(AUTH_SASL, b"SCRAM-SHA-256\0\0"))
                    .await
                    .unwrap();
                received.extend(read_message(&mut socket).await);
                socket
                    .write_all(&authentication(AUTH_OK, b""))
                    .await
                    .unwrap();
            }
            Script::TrustImmediately => socket
                .write_all(&authentication(AUTH_OK, b""))
                .await
                .unwrap(),
            Script::AskCleartext => {
                socket
                    .write_all(&authentication(AUTH_CLEARTEXT, b""))
                    .await
                    .unwrap();
                received.extend(read_message(&mut socket).await);
            }
        }
        socket.write_all(b"Z\0\0\0\x05I").await.ok();
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            socket.read_to_end(&mut rest),
        )
        .await;
        received
    });
    (port, handle)
}

fn config(port: u16) -> Config {
    format!("postgres://app:secret@127.0.0.1:{port}/db?sslmode=disable")
        .parse()
        .unwrap()
}

#[tokio::test]
async fn should_refuseConnection_when_serverSkipsScramProof() {
    let (port, server) = serve(Script::SkipScramProof).await;

    let error = Connection::connect(config(port)).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Authentication, "{error:?}");
    server.await.unwrap();
}

#[tokio::test]
async fn should_refuseConnection_when_bindingRequiredButServerTrustsImmediately() {
    let (port, server) = serve(Script::TrustImmediately).await;

    let error = Connection::connect(config(port).channel_binding(ChannelBinding::Require))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Authentication, "{error:?}");
    server.await.unwrap();
}

#[tokio::test]
async fn should_neverSendPassword_when_cleartextRequestedWithoutVerifiedTls() {
    let (port, server) = serve(Script::AskCleartext).await;

    let error = Connection::connect(config(port)).await.unwrap_err();
    let received = server.await.unwrap();

    assert_eq!(error.kind(), ErrorKind::Authentication, "{error:?}");
    assert!(
        received.is_empty(),
        "client sent a password message: {received:?}"
    );
}

#[tokio::test]
async fn should_neverSendPassword_when_cleartextRequestedWhileBindingRequired() {
    let (port, server) = serve(Script::AskCleartext).await;

    let error = Connection::connect(
        config(port)
            .channel_binding(ChannelBinding::Require)
            .allow_cleartext_over_plain(true),
    )
    .await
    .unwrap_err();
    let received = server.await.unwrap();

    assert_eq!(error.kind(), ErrorKind::Authentication, "{error:?}");
    assert!(received.is_empty());
}

#[tokio::test]
async fn should_refuseHugeMessage_when_sentBeforeAuthentication() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_startup(&mut socket).await;
        socket
            .write_all(&[b'R', 0x3f, 0xff, 0xff, 0xff])
            .await
            .unwrap();
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            socket.read_to_end(&mut rest),
        )
        .await;
    });

    let error = Connection::connect(config(port)).await.unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Protocol, "{error:?}");
    server.await.unwrap();
}
