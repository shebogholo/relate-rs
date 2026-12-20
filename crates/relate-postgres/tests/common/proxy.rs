use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

const MODE_PASS: u8 = 0;
const MODE_STALL: u8 = 1;
const MODE_DRIP: u8 = 2;

#[derive(Clone)]
pub struct Proxy {
    pub port: u16,
    mode: Arc<AtomicU8>,
    cut: broadcast::Sender<()>,
}

impl Proxy {
    pub async fn start(target: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mode = Arc::new(AtomicU8::new(MODE_PASS));
        let (cut, _) = broadcast::channel(4);
        let proxy = Self { port, mode, cut };
        let accept = proxy.clone();
        let target = target.to_owned();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = TcpStream::connect(&target).await else {
                    continue;
                };
                let proxy = accept.clone();
                tokio::spawn(async move { proxy.relay(client, server).await });
            }
        });
        proxy
    }

    pub fn stall(&self) {
        self.mode.store(MODE_STALL, Ordering::SeqCst);
    }

    pub fn drip(&self) {
        self.mode.store(MODE_DRIP, Ordering::SeqCst);
    }

    pub fn pass(&self) {
        self.mode.store(MODE_PASS, Ordering::SeqCst);
    }

    pub fn cut(&self) {
        let _ = self.cut.send(());
    }

    async fn relay(self, client: TcpStream, server: TcpStream) {
        let (client_read, client_write) = client.into_split();
        let (server_read, server_write) = server.into_split();
        let mut cut = self.cut.subscribe();
        let upstream = pump(client_read, server_write, self.mode.clone());
        let downstream = pump(server_read, client_write, self.mode.clone());
        tokio::select! {
            _ = upstream => {}
            _ = downstream => {}
            _ = cut.recv() => {}
        }
    }
}

async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mode: Arc<AtomicU8>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let Ok(n) = from.read(&mut buf).await else {
            return;
        };
        if n == 0 {
            return;
        }
        let mut sent = 0;
        while sent < n {
            match mode.load(Ordering::SeqCst) {
                MODE_STALL => tokio::time::sleep(Duration::from_millis(10)).await,
                MODE_DRIP => {
                    if to.write_all(&buf[sent..=sent]).await.is_err() {
                        return;
                    }
                    sent += 1;
                    tokio::task::yield_now().await;
                }
                _ => {
                    if to.write_all(&buf[sent..n]).await.is_err() {
                        return;
                    }
                    sent = n;
                }
            }
        }
    }
}
