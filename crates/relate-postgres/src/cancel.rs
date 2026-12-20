use std::sync::Arc;

use bytes::BytesMut;
use relate_common::{Error, ErrorKind, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::Config;
use crate::connection::{BackendKey, Connection, Endpoint};
use crate::proto::frontend;

#[derive(Clone)]
pub struct CancelToken {
    config: Arc<Config>,
    endpoint: Endpoint,
    key: BackendKey,
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken")
            .field("endpoint", &self.endpoint)
            .field("process_id", &self.key.process_id)
            .field("secret_key", &"***")
            .finish()
    }
}

impl CancelToken {
    pub async fn cancel(&self) -> Result<(), Error> {
        let (mut stream, _) = open_for_cancel(&self.config, &self.endpoint).await?;
        let mut request = BytesMut::new();
        frontend::cancel_request(&mut request, self.key.process_id, &self.key.secret_key)?;
        stream
            .write_all(&request)
            .await
            .map_err(Error::connection_lost)?;
        stream.flush().await.map_err(Error::connection_lost)?;
        let mut sink = [0u8; 1];
        let _ = stream.read(&mut sink).await;
        Ok(())
    }
}

async fn open_for_cancel(config: &Config, endpoint: &Endpoint) -> Result<(Stream, bool), Error> {
    crate::connect::open_stream_for(config, &endpoint.host, endpoint.port).await
}

impl Connection {
    pub fn cancel_token(&self) -> Option<CancelToken> {
        self.backend_key.as_ref().map(|key| CancelToken {
            config: self.config.clone(),
            endpoint: self.endpoint.clone(),
            key: key.clone(),
        })
    }
}

pub(crate) async fn send_cancel(connection: &Connection) -> Result<(), Error> {
    let token = connection
        .cancel_token()
        .ok_or_else(|| Error::new(ErrorKind::Unsupported, "server did not send a cancel key"))?;
    let limit = connection.config.recovery_timeout;
    tokio::time::timeout(limit, token.cancel())
        .await
        .map_err(|_| {
            Error::new(
                ErrorKind::Timeout,
                format!("cancel request did not finish within {limit:?}"),
            )
        })?
}
