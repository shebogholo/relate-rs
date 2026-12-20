use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::BytesMut;
#[cfg(feature = "tls")]
use relate_common::TlsMode;
use relate_common::{Error, ErrorKind, Stream};
#[cfg(feature = "tls")]
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use zeroize::{Zeroize, Zeroizing};

use crate::config::{ChannelBinding, Config, Host};
use crate::connection::{
    BackendKey, Connection, Endpoint, REQUIRED_ENCODING, STARTUP_MESSAGE_LIMIT, database_error,
    unexpected,
};
use crate::proto::backend::{Authentication, Message, TransactionStatus};
use crate::proto::frontend;
use crate::proto::scram::{self, ScramClient};
use crate::statement::StatementCache;

#[cfg(feature = "tls")]
const SSL_ACCEPTED: u8 = b'S';
#[cfg(feature = "tls")]
const SSL_REFUSED: u8 = b'N';
#[cfg(feature = "tls")]
const ALPN_POSTGRESQL: &[u8] = b"postgresql";
const SUPPORTED_MINOR_VERSIONS: [i32; 2] = [0, 2];
const SECRET_MESSAGE_OVERHEAD: usize = 64;
const PROTOCOL_MINOR_MASK: i32 = 0xFFFF;
const REQUESTED_MINOR_VERSION: i32 = frontend::PROTOCOL_3_2 & PROTOCOL_MINOR_MASK;

impl Connection {
    pub async fn connect(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let config = Arc::new(config);
        let mut last_error = None;
        for (host, port) in config.targets()? {
            let attempt = tokio::time::timeout(
                config.connect_timeout,
                connect_one(config.clone(), host.clone(), port),
            )
            .await;
            let error = match attempt {
                Ok(Ok(connection)) => return Ok(connection),
                Ok(Err(error)) => error,
                Err(_) => Error::new(
                    ErrorKind::Connect,
                    format!(
                        "connecting to {host}:{port} did not finish within {:?}",
                        config.connect_timeout
                    ),
                )
                .with_reached_server(false),
            };
            if !is_worth_next_host(&error) {
                return Err(error);
            }
            tracing::warn!(target: "relate::postgres", server_address = %host, server_port = port, error = %error, "connection attempt failed; trying the next host");
            last_error = Some(error);
        }
        Err(last_error.unwrap_or_else(|| Error::config("no hosts to connect to")))
    }
}

fn is_worth_next_host(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Connect | ErrorKind::ConnectionLost | ErrorKind::Timeout | ErrorKind::Tls
    )
}

async fn connect_one(config: Arc<Config>, host: Host, port: u16) -> Result<Connection, Error> {
    let (stream, is_tls) = open_stream(&config, &host, port).await?;
    let mut connection = Connection {
        stream,
        read_buf: BytesMut::with_capacity(8 * 1024),
        write_buf: BytesMut::with_capacity(8 * 1024),
        statements: StatementCache::new(config.statement_cache_size),
        endpoint: Endpoint {
            is_peer_verified: is_tls && is_verifying_mode(&config, &host),
            host,
            port,
            is_tls,
        },
        config,
        backend_key: None,
        parameters: HashMap::new(),
        transaction: TransactionStatus::Idle,
        pending_syncs: 0,
        needs_sync: false,
        is_copy_in: false,
        is_in_call: false,
        is_closed: false,
        pending_rollback: None,
        next_statement_id: 0,
        notifications: VecDeque::new(),
        notice_handler: None,
        protocol_minor: REQUESTED_MINOR_VERSION,
        message_limit: STARTUP_MESSAGE_LIMIT,
        was_cancel_confirmed: false,
        is_cancel_conclusive: false,
    };
    connection.startup().await?;
    Ok(connection)
}

#[cfg(feature = "tls")]
fn is_verifying_mode(config: &Config, host: &Host) -> bool {
    match host {
        Host::Tcp(name) => config.tls.effective_mode(name) != TlsMode::Insecure,
        Host::Unix(_) => false,
    }
}

#[cfg(not(feature = "tls"))]
fn is_verifying_mode(_config: &Config, _host: &Host) -> bool {
    false
}

fn connect_error(host: &Host, port: u16, error: std::io::Error) -> Error {
    Error::new(
        ErrorKind::Connect,
        format!("cannot connect to {host}:{port}"),
    )
    .with_source(error)
    .with_reached_server(false)
}

pub(crate) async fn open_stream_for(
    config: &Config,
    host: &Host,
    port: u16,
) -> Result<(Stream, bool), Error> {
    open_stream(config, host, port).await
}

async fn open_stream(config: &Config, host: &Host, port: u16) -> Result<(Stream, bool), Error> {
    match host {
        Host::Unix(path) => open_unix(&unix_socket_path(path, port), host, port).await,
        Host::Tcp(name) => {
            let tcp = relate_common::stream::connect_tcp(name, port, config.keepalive)
                .await
                .map_err(|error| connect_error(host, port, error))?;
            negotiate_tls(config, name, tcp).await
        }
    }
}

fn unix_socket_path(path: &Path, port: u16) -> PathBuf {
    if path.is_dir() {
        path.join(format!(".s.PGSQL.{port}"))
    } else {
        path.to_path_buf()
    }
}

#[cfg(unix)]
async fn open_unix(path: &Path, host: &Host, port: u16) -> Result<(Stream, bool), Error> {
    let socket = tokio::net::UnixStream::connect(path)
        .await
        .map_err(|error| connect_error(host, port, error))?;
    Ok((Stream::Unix(socket), false))
}

#[cfg(not(unix))]
async fn open_unix(_path: &Path, _host: &Host, _port: u16) -> Result<(Stream, bool), Error> {
    Err(Error::config(
        "Unix sockets are not available on this platform",
    ))
}

#[cfg(feature = "tls")]
async fn negotiate_tls(
    config: &Config,
    host: &str,
    mut tcp: tokio::net::TcpStream,
) -> Result<(Stream, bool), Error> {
    let mode = config.tls.effective_mode(host);
    if mode == TlsMode::Disable {
        return Ok((Stream::Tcp(tcp), false));
    }
    if config.direct_tls {
        let mut tls = config.tls.clone();
        tls.alpn = vec![ALPN_POSTGRESQL.to_vec()];
        let stream = tls.connect(tcp, host, mode).await?;
        return Ok((Stream::Tls(Box::new(stream)), true));
    }
    let mut request = BytesMut::new();
    frontend::ssl_request(&mut request);
    tcp.write_all(&request)
        .await
        .map_err(Error::connection_lost)?;
    let answer = tcp.read_u8().await.map_err(Error::connection_lost)?;
    match answer {
        SSL_ACCEPTED => {
            let stream = config.tls.connect(tcp, host, mode).await?;
            Ok((Stream::Tls(Box::new(stream)), true))
        }
        SSL_REFUSED if mode.is_required() => Err(Error::new(
            ErrorKind::Tls,
            format!("server {host} does not accept TLS, but TLS mode {mode:?} requires it"),
        )),
        SSL_REFUSED => {
            tracing::warn!(target: "relate::postgres", server_address = host, "server refused TLS; continuing without encryption (TlsMode::Prefer)");
            Ok((Stream::Tcp(tcp), false))
        }
        other => Err(Error::protocol(format!(
            "unexpected answer {other:#04x} to the TLS request"
        ))),
    }
}

#[cfg(not(feature = "tls"))]
async fn negotiate_tls(
    _config: &Config,
    _host: &str,
    tcp: tokio::net::TcpStream,
) -> Result<(Stream, bool), Error> {
    Ok((Stream::Tcp(tcp), false))
}

impl Connection {
    async fn startup(&mut self) -> Result<(), Error> {
        let config = self.config.clone();
        let mut parameters: Vec<(&str, &str)> = vec![
            ("user", config.user.as_str()),
            ("client_encoding", REQUIRED_ENCODING),
            ("DateStyle", "ISO, MDY"),
        ];
        if let Some(database) = &config.database {
            parameters.push(("database", database));
        }
        if let Some(name) = &config.application_name {
            parameters.push(("application_name", name));
        }
        if let Some(options) = &config.options {
            parameters.push(("options", options));
        }
        frontend::startup(&mut self.write_buf, frontend::PROTOCOL_3_2, &parameters)?;
        self.flush().await?;
        self.authenticate().await?;
        self.pending_syncs = 1;
        self.read_session_start().await?;
        self.check_session()?;
        self.message_limit = self.config.max_message_len;
        Ok(())
    }

    async fn authenticate(&mut self) -> Result<(), Error> {
        let mut scram: Option<ScramClient> = None;
        let mut is_server_verified = false;
        loop {
            match self.read_message().await? {
                Message::Authentication(Authentication::Ok) => {
                    return self.accept_authentication(scram.as_ref(), is_server_verified);
                }
                Message::Authentication(Authentication::Cleartext) => {
                    self.refuse_unless_password_allowed("a cleartext password")?;
                    self.send_cleartext().await?
                }
                Message::Authentication(Authentication::Md5 { salt }) => {
                    self.refuse_when_binding_required("MD5 password authentication")?;
                    self.send_md5(salt).await?
                }
                Message::Authentication(Authentication::Sasl { mechanisms }) => {
                    if scram.is_some() {
                        return Err(Error::protocol("server started SASL authentication twice"));
                    }
                    scram = Some(self.start_scram(&mechanisms).await?);
                }
                Message::Authentication(Authentication::SaslContinue(data)) => {
                    let client = scram
                        .as_mut()
                        .ok_or_else(|| Error::protocol("SASL continue without SASL start"))?;
                    let response = Zeroizing::new(client.client_final(&data)?);
                    self.send_secret(response.len(), |out| {
                        frontend::sasl_response(out, &response)
                    })
                    .await?;
                }
                Message::Authentication(Authentication::SaslFinal(data)) => {
                    let client = scram
                        .as_ref()
                        .ok_or_else(|| Error::protocol("SASL final without SASL start"))?;
                    client.verify_server_final(&data)?;
                    is_server_verified = true;
                }
                Message::Authentication(Authentication::Unsupported(code)) => {
                    return Err(Error::new(
                        ErrorKind::Authentication,
                        format!(
                            "server asked for authentication method {code}, which relate does not support"
                        ),
                    ));
                }
                Message::NegotiateProtocolVersion {
                    newest_minor,
                    unsupported,
                } => {
                    self.accept_protocol_version(newest_minor, &unsupported)?;
                }
                Message::ErrorResponse(error) => {
                    return Err(database_error(error).with_connection_usable(false));
                }
                other => return Err(unexpected(&other)),
            }
        }
    }

    fn accept_authentication(
        &self,
        scram: Option<&ScramClient>,
        is_server_verified: bool,
    ) -> Result<(), Error> {
        if scram.is_some() && !is_server_verified {
            return Err(Error::new(
                ErrorKind::Authentication,
                "server ended SCRAM authentication without proving it knows the password; refusing the connection",
            ));
        }
        let is_bound = scram.is_some_and(ScramClient::is_channel_bound);
        if self.config.channel_binding == ChannelBinding::Require
            && !(is_bound && is_server_verified)
        {
            return Err(Error::new(
                ErrorKind::Authentication,
                "channel binding is required, but the server accepted the connection without SCRAM-SHA-256-PLUS",
            ));
        }
        Ok(())
    }

    fn refuse_when_binding_required(&self, method: &str) -> Result<(), Error> {
        if self.config.channel_binding == ChannelBinding::Require {
            return Err(Error::new(
                ErrorKind::Authentication,
                format!("server asked for {method}, but channel binding is required"),
            ));
        }
        Ok(())
    }

    fn refuse_unless_password_allowed(&self, method: &str) -> Result<(), Error> {
        self.refuse_when_binding_required(method)?;
        if self.endpoint.is_peer_verified || self.config.allow_cleartext_over_plain {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Authentication,
            format!(
                "server asked for {method} over a connection whose server identity is not verified; use verified TLS or allow_cleartext_over_plain"
            ),
        ))
    }

    fn accept_protocol_version(
        &mut self,
        newest: i32,
        unsupported: &[String],
    ) -> Result<(), Error> {
        let newest_minor = newest & PROTOCOL_MINOR_MASK;
        if !SUPPORTED_MINOR_VERSIONS.contains(&newest_minor) {
            return Err(Error::protocol(format!(
                "server offered unsupported protocol version 3.{newest_minor}"
            )));
        }
        if !unsupported.is_empty() {
            tracing::debug!(target: "relate::postgres", options = ?unsupported, "server does not support some protocol options");
        }
        self.protocol_minor = newest_minor;
        Ok(())
    }

    fn password(&self) -> Result<&str, Error> {
        self.config
            .password
            .as_ref()
            .map(|secret| secret.expose())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Authentication,
                    "server requires a password but none was configured",
                )
            })
    }

    async fn send_cleartext(&mut self) -> Result<(), Error> {
        let config = self.config.clone();
        let password = config
            .password
            .as_ref()
            .map(|secret| secret.expose())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::Authentication,
                    "server requires a password but none was configured",
                )
            })?;
        self.send_secret(password.len(), |out| frontend::password(out, password))
            .await
    }

    async fn send_secret<F>(&mut self, secret_len: usize, encode: F) -> Result<(), Error>
    where
        F: FnOnce(&mut BytesMut) -> Result<(), Error>,
    {
        self.flush().await?;
        let mut message = BytesMut::with_capacity(SECRET_MESSAGE_OVERHEAD + secret_len);
        let encoded = encode(&mut message);
        let sent = match encoded {
            Ok(()) => self.write_secret(&message).await,
            Err(error) => Err(error),
        };
        message.as_mut().zeroize();
        sent
    }

    async fn write_secret(&mut self, message: &[u8]) -> Result<(), Error> {
        let written = match self.stream.write_all(message).await {
            Ok(()) => self.stream.flush().await,
            Err(error) => Err(error),
        };
        written.map_err(|error| self.fail(Error::connection_lost(error)))
    }

    #[cfg(feature = "md5")]
    async fn send_md5(&mut self, salt: [u8; 4]) -> Result<(), Error> {
        use md5::{Digest, Md5};
        tracing::warn!(target: "relate::postgres", "server uses MD5 password authentication, which is deprecated; switch it to SCRAM-SHA-256");
        let hex = |bytes: &[u8]| {
            let mut out = Zeroizing::new(String::with_capacity(bytes.len() * 2));
            for nibble in bytes.iter().flat_map(|byte| [byte >> 4, byte & 0x0f]) {
                out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
            }
            out
        };
        let inner = hex(&Md5::new()
            .chain_update(self.password()?)
            .chain_update(&self.config.user)
            .finalize());
        let outer = hex(&Md5::new()
            .chain_update(inner.as_bytes())
            .chain_update(salt)
            .finalize());
        let response = Zeroizing::new(format!("md5{}", outer.as_str()));
        self.send_secret(response.len(), |out| frontend::password(out, &response))
            .await
    }

    #[cfg(not(feature = "md5"))]
    async fn send_md5(&mut self, _salt: [u8; 4]) -> Result<(), Error> {
        Err(Error::new(
            ErrorKind::Authentication,
            "server asked for MD5 password authentication; enable the md5 feature or switch the server to SCRAM-SHA-256",
        ))
    }

    async fn start_scram(&mut self, mechanisms: &[String]) -> Result<ScramClient, Error> {
        let offers = |name: &str| mechanisms.iter().any(|mechanism| mechanism == name);
        let binding_mode = self.config.channel_binding;
        let certificate = self.server_certificate();
        let (mechanism, binding) = match (
            offers(scram::SCRAM_SHA_256_PLUS),
            certificate,
            binding_mode,
        ) {
            (true, Some(certificate), ChannelBinding::Prefer | ChannelBinding::Require) => (
                scram::SCRAM_SHA_256_PLUS,
                scram::ChannelBinding::TlsServerEndPoint(scram::tls_server_end_point(&certificate)),
            ),
            (_, _, ChannelBinding::Require) => {
                return Err(Error::new(
                    ErrorKind::Authentication,
                    "channel binding is required but the server or connection does not support SCRAM-SHA-256-PLUS",
                ));
            }
            _ if offers(scram::SCRAM_SHA_256) => {
                let binding = if self.endpoint.is_tls && binding_mode != ChannelBinding::Disable {
                    scram::ChannelBinding::ClientOnly
                } else {
                    scram::ChannelBinding::Unsupported
                };
                (scram::SCRAM_SHA_256, binding)
            }
            _ => {
                return Err(Error::new(
                    ErrorKind::Authentication,
                    format!(
                        "server offered SASL mechanisms {mechanisms:?}, none of which relate supports"
                    ),
                ));
            }
        };
        let client = ScramClient::new(self.password()?, binding)?;
        frontend::sasl_initial_response(&mut self.write_buf, mechanism, &client.client_first())?;
        self.flush().await?;
        Ok(client)
    }

    #[cfg(feature = "tls")]
    fn server_certificate(&self) -> Option<Vec<u8>> {
        self.stream.peer_certificate()
    }

    #[cfg(not(feature = "tls"))]
    fn server_certificate(&self) -> Option<Vec<u8>> {
        None
    }

    async fn read_session_start(&mut self) -> Result<(), Error> {
        loop {
            match self.read_message().await? {
                Message::BackendKeyData {
                    process_id,
                    secret_key,
                } => {
                    self.backend_key = Some(BackendKey {
                        process_id,
                        secret_key,
                    });
                }
                Message::NegotiateProtocolVersion {
                    newest_minor,
                    unsupported,
                } => {
                    self.accept_protocol_version(newest_minor, &unsupported)?;
                }
                Message::ReadyForQuery(_) => return Ok(()),
                Message::ErrorResponse(error) => {
                    return Err(database_error(error).with_connection_usable(false));
                }
                other => return Err(unexpected(&other)),
            }
        }
    }

    fn check_session(&self) -> Result<(), Error> {
        match self.parameter("client_encoding") {
            Some(REQUIRED_ENCODING) => Ok(()),
            other => Err(Error::config(format!(
                "server uses client_encoding {other:?}; relate requires UTF8"
            ))),
        }?;
        if self.parameter("integer_datetimes") == Some("off") {
            return Err(Error::config(
                "server uses floating-point timestamps, which relate does not support",
            ));
        }
        Ok(())
    }
}
