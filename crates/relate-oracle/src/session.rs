use std::sync::Arc;

use bytes::BytesMut;
use relate_common::{Error, ErrorKind, Stream};

use crate::cache::StatementCache;
use crate::call::CallHandler;
use crate::config::{Address, AuthMode, Config, Protocol};
use crate::connection::{Connection, ServerVersion};
use crate::error::database_error;
use crate::proto::auth::{
    KEY_SERIAL_NUM, KEY_SESSION_ID, KEY_VERSION_NO, generate_verifier, verify_server_response,
};
use crate::proto::capabilities::Capabilities;
use crate::proto::connect::{
    ConnectOptions, ConnectReply, decode_connect_reply, encode_connect, parse_redirect,
    refused_error,
};
use crate::proto::constants::*;
use crate::proto::messages::{
    AuthHandler, AuthIdentity, AuthPhaseTwo, DataTypesHandler, ProtocolHandler, Sequence,
    auth_phase_one, auth_phase_two, data_types_request, protocol_request,
};
use crate::proto::response::Outcome;
use crate::transport::Transport;

const MAX_REDIRECTS: usize = 8;
const MAX_RESENDS: usize = 4;
const CONNECTION_ID_LEN: usize = 16;
const TERMINAL: &str = "unknown";
const CLIENT_VERSION: u32 = 1 << VERSION_SHIFT_MINOR_OLD;
const VERSION_SHIFT_MAJOR: u32 = 24;
const VERSION_SHIFT_MINOR_NEW: u32 = 16;
const VERSION_SHIFT_UPDATE: u32 = 12;
const VERSION_SHIFT_RELEASE_NEW: u32 = 4;
const VERSION_SHIFT_MINOR_OLD: u32 = 20;
const VERSION_SHIFT_RELEASE_OLD: u32 = 8;
const BYTE_MASK: u32 = 0xff;
const NIBBLE_MASK: u32 = 0x0f;

impl Connection {
    pub async fn connect(config: Config) -> Result<Self, Error> {
        config.validate()?;
        let config = Arc::new(config);
        let mut last_error = None;
        for attempt in 0..=config.retry_count {
            if attempt > 0 {
                tokio::time::sleep(config.retry_delay).await;
            }
            for address in &config.addresses {
                match tokio::time::timeout(
                    config.connect_timeout,
                    connect_address(config.clone(), address.clone()),
                )
                .await
                {
                    Ok(Ok(connection)) => return Ok(connection),
                    Ok(Err(error)) if is_final(&error) => return Err(error),
                    Ok(Err(error)) => {
                        tracing::debug!(%address, %error, "connecting to oracle address failed; trying the next one");
                        last_error = Some(error);
                    }
                    Err(_) => {
                        tracing::debug!(%address, "connecting to oracle address timed out");
                        last_error = Some(Error::new(
                            ErrorKind::Connect,
                            format!(
                                "connecting to {address} timed out after {:?}",
                                config.connect_timeout
                            ),
                        ));
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| Error::config("no database address configured")))
    }
}

fn is_final(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Authentication | ErrorKind::Config | ErrorKind::Unsupported
    )
}

async fn connect_address(config: Arc<Config>, address: Address) -> Result<Connection, Error> {
    let connection_id = random_connection_id()?;
    let mut target = address.clone();
    let mut connect_data = config.connect_descriptor(&target, &connection_id);
    let mut transport = Transport::new(open_stream(&config, &target).await?);
    let mut packet_flags = 0;
    let mut redirects = 0;
    let mut resends = 0;
    let accept = loop {
        let mut out = BytesMut::new();
        let options = ConnectOptions {
            sdu: config.sdu,
            packet_flags,
            supports_oob: target.protocol == Protocol::Tcp && transport.can_send_urgent(),
        };
        encode_connect(
            transport.codec(),
            connect_data.as_bytes(),
            options,
            &mut out,
        );
        transport.queue_raw(&out);
        transport
            .flush()
            .await
            .map_err(|error| connect_error(&target, error))?;
        let packet = transport
            .read_packet()
            .await
            .map_err(|error| connect_error(&target, error))?;
        match decode_connect_reply(&packet)? {
            ConnectReply::Accepted(accept) => break accept,
            ConnectReply::Refused { code, message } => {
                return Err(refused_error(code, &message, &target.to_string()));
            }
            ConnectReply::Resend if resends < MAX_RESENDS => {
                if packet.flags & PACKET_FLAG_TLS_RENEGOTIATE != 0 {
                    return Err(Error::new(
                        ErrorKind::Unsupported,
                        "server asked to renegotiate TLS, which is not supported",
                    ));
                }
                resends += 1;
            }
            ConnectReply::Redirect { data_len } if redirects < MAX_REDIRECTS => {
                redirects += 1;
                let (address_text, new_connect_data) =
                    read_redirect(&mut transport, data_len).await?;
                target = redirect_address(&address_text, &target)?;
                connect_data = new_connect_data;
                packet_flags = PACKET_FLAG_REDIRECT;
                tracing::debug!(%target, "oracle listener redirected the connection");
                transport.replace_stream(open_stream(&config, &target).await?);
            }
            _ => {
                return Err(Error::new(
                    ErrorKind::Connect,
                    format!("listener at {target} sent too many resend or redirect replies"),
                ));
            }
        }
    };
    transport.accept(accept.sdu);
    let mut caps = Capabilities::new();
    let client_supports_oob = target.protocol == Protocol::Tcp && transport.can_send_urgent();
    caps.adjust_for_accept(&accept, client_supports_oob);
    let mut connection = Connection::from_parts(transport, caps, config.clone(), target);
    connection.check_out_of_band().await?;
    connection.negotiate().await?;
    connection.authenticate().await?;
    tracing::debug!(address = %address, version = ?connection.server_version, "connected to oracle");
    Ok(connection)
}

fn connect_error(target: &Address, error: Error) -> Error {
    Error::new(ErrorKind::Connect, format!("connecting to {target} failed")).with_source(error)
}

async fn open_stream(config: &Config, address: &Address) -> Result<Stream, Error> {
    config.check_transport(address)?;
    let tcp = relate_common::stream::connect_tcp(&address.host, address.port, true)
        .await
        .map_err(|error| {
            Error::new(
                ErrorKind::Connect,
                format!("TCP connection to {address} failed"),
            )
            .with_source(error)
        })?;
    match address.protocol {
        Protocol::Tcp => Ok(Stream::Tcp(tcp)),
        Protocol::Tcps => open_tls(config, address, tcp).await,
    }
}

#[cfg(feature = "tls")]
async fn open_tls(
    config: &Config,
    address: &Address,
    tcp: tokio::net::TcpStream,
) -> Result<Stream, Error> {
    let mode = config.tls_mode(address);
    if mode == relate_common::TlsMode::Disable {
        return Err(Error::config(format!(
            "{address} uses tcps but TLS is disabled"
        )));
    }
    let tls = config.tls.connect(tcp, &address.host, mode).await?;
    Ok(Stream::Tls(Box::new(tls)))
}

#[cfg(not(feature = "tls"))]
async fn open_tls(
    _config: &Config,
    address: &Address,
    _tcp: tokio::net::TcpStream,
) -> Result<Stream, Error> {
    Err(Error::config(format!(
        "{address} uses tcps, which needs the tls feature"
    )))
}

async fn read_redirect(
    transport: &mut Transport,
    data_len: u16,
) -> Result<(String, String), Error> {
    let packet = transport.read_packet().await?;
    let body = if packet.kind == PACKET_TYPE_DATA {
        packet.data_body()
    } else {
        packet.payload.clone()
    };
    let data = body
        .get(..usize::from(data_len))
        .ok_or_else(|| Error::protocol("redirect data is shorter than announced"))?;
    parse_redirect(data)
}

fn redirect_address(text: &str, current: &Address) -> Result<Address, Error> {
    let config: Config = text.parse()?;
    let mut address = config
        .addresses
        .into_iter()
        .next()
        .ok_or_else(|| Error::protocol(format!("redirect address {text:?} has no host")))?;
    if current.protocol == Protocol::Tcps {
        address.protocol = Protocol::Tcps;
    }
    Ok(address)
}

fn random_connection_id() -> Result<String, Error> {
    let mut bytes = [0u8; CONNECTION_ID_LEN];
    getrandom::fill(&mut bytes).map_err(|error| {
        Error::new(
            ErrorKind::Connect,
            format!("system random generator failed: {error}"),
        )
    })?;
    Ok(relate_common::base64_encode(&bytes))
}

impl Connection {
    pub(crate) fn from_parts(
        transport: Transport,
        mut caps: Capabilities,
        config: Arc<Config>,
        address: Address,
    ) -> Self {
        caps.max_value_size = config.max_value_size;
        let cache = StatementCache::new(config.statement_cache_size);
        Self {
            transport,
            caps,
            sequence: Sequence::default(),
            config,
            address,
            cache,
            cursors_to_close: Vec::new(),
            is_busy: false,
            is_awaiting_response: false,
            is_closed: false,
            is_in_transaction: false,
            needs_rollback: false,
            in_flight_cursor: None,
            is_lob_locator_mode: false,
            connection_id: crate::cursor_registry::next_connection_id(),
            is_cancel_conclusive: false,
            must_close: false,
            object_types: crate::types::TypeCatalog::new(),
            object_type_ids: std::collections::HashMap::new(),
            object_type_names: std::collections::HashMap::new(),
            session_generation: 0,
            next_cursor_token: 0,
            live_cursors: std::collections::HashMap::new(),
            unconfirmed_closes: Vec::new(),
            abandon_outcome: crate::connection::AbandonOutcome::Unknown,
            in_flight: None,
            pending: BytesMut::new(),
            is_resetting: false,
            is_after_reset: false,
            is_break_sent: false,
            is_urgent_break: false,
            has_reset_since_break: false,
            server_version: None,
            session_id: None,
            serial_num: None,
        }
    }

    async fn negotiate(&mut self) -> Result<(), Error> {
        let supports_end_of_response = self.caps.supports_end_of_response;
        self.caps.supports_end_of_response = false;
        let (outcome, handler) = self
            .connect_call(
                protocol_request(),
                CallHandler::Protocol(ProtocolHandler::default()),
            )
            .await?;
        self.check_connect_error(&outcome)?;
        let info = match handler {
            CallHandler::Protocol(protocol) => protocol.info,
            _ => None,
        }
        .ok_or_else(|| Error::protocol("server did not answer the protocol negotiation"))?;
        check_charsets(info.charset_id, info.ncharset_id)?;
        self.caps.charset_id = info.charset_id;
        self.caps.ncharset_id = info.ncharset_id;
        self.caps.adjust_for_server_compile_caps(&info.compile_caps);
        self.caps.adjust_for_server_runtime_caps(&info.runtime_caps);
        let (outcome, _) = self
            .connect_call(
                data_types_request(&self.caps),
                CallHandler::DataTypes(DataTypesHandler),
            )
            .await?;
        self.check_connect_error(&outcome)?;
        self.caps.supports_end_of_response = supports_end_of_response;
        Ok(())
    }

    async fn authenticate(&mut self) -> Result<(), Error> {
        let config = self.config.clone();
        let pid = std::process::id().to_string();
        let identity = AuthIdentity {
            user: &config.user,
            auth_mode: auth_mode(config.auth_mode),
            terminal: TERMINAL,
            program: &config.program,
            machine: &config.machine,
            pid: &pid,
            os_user: &config.os_user,
        };
        let body = auth_phase_one(&self.caps, &mut self.sequence, &identity);
        let (outcome, handler) = self
            .connect_call(body, CallHandler::Auth(AuthHandler::default()))
            .await?;
        self.check_auth_error(&outcome)?;
        let phase_one = auth_handler(handler)?;
        config.check_verifier(&self.address.host, phase_one.verifier_type)?;
        let verifier = generate_verifier(
            config.password.expose().as_bytes(),
            &phase_one.session_data,
            phase_one.verifier_type,
        )?;
        let alter_session = format!("ALTER SESSION SET TIME_ZONE='{}'\0", config.time_zone);
        let phase = AuthPhaseTwo {
            session_key_hex: &verifier.session_key_hex,
            speedy_key_hex: verifier.speedy_key_hex.as_deref(),
            encrypted_password_hex: &verifier.encrypted_password_hex,
            driver_name: &config.driver_name,
            client_version: CLIENT_VERSION,
            alter_session: &alter_session,
            edition: config.edition.as_deref(),
            connection_class: config
                .connection_class
                .as_deref()
                .filter(|_| config.is_drcp()),
            purity: config.effective_purity(false).wire_value(),
            proxy_user: config.proxy_user.as_deref(),
        };
        let body = auth_phase_two(&self.caps, &mut self.sequence, &identity, &phase);
        let (outcome, handler) = self
            .connect_call(body, CallHandler::Auth(AuthHandler::default()))
            .await?;
        self.check_auth_error(&outcome)?;
        let phase_two = auth_handler(handler)?;
        verify_server_response(&verifier.combo_key, &phase_two.session_data)?;
        self.apply_session_data(&phase_two);
        Ok(())
    }

    fn apply_session_data(&mut self, handler: &AuthHandler) {
        let data = &handler.session_data;
        self.session_id = data
            .get(KEY_SESSION_ID)
            .and_then(|value| value.parse().ok());
        self.serial_num = data
            .get(KEY_SERIAL_NUM)
            .and_then(|value| value.parse().ok());
        self.server_version = data
            .get(KEY_VERSION_NO)
            .and_then(|value| value.parse::<u32>().ok())
            .map(|number| {
                decode_version(
                    number,
                    self.caps.has_field_version(CCAP_FIELD_VERSION_18_1_EXT_1),
                )
            });
    }

    async fn connect_call(
        &mut self,
        body: crate::proto::buffer::Writer,
        handler: CallHandler,
    ) -> Result<(Outcome, CallHandler), Error> {
        self.exchange(body, handler).await.map_err(|error| {
            Error::new(ErrorKind::Connect, "connection handshake failed").with_source(error)
        })
    }

    fn check_connect_error(&self, outcome: &Outcome) -> Result<(), Error> {
        match &outcome.error {
            Some(info) if info.number != 0 => Err(Error::new(
                ErrorKind::Connect,
                "server rejected the connection handshake",
            )
            .with_source(database_error(info))),
            _ => Ok(()),
        }
    }

    fn check_auth_error(&self, outcome: &Outcome) -> Result<(), Error> {
        match &outcome.error {
            Some(info) if info.number != 0 => {
                let source = database_error(info);
                let kind = if source.kind() == ErrorKind::Other {
                    ErrorKind::Authentication
                } else {
                    source.kind()
                };
                Err(Error::new(kind, "authentication failed").with_source(source))
            }
            _ => Ok(()),
        }
    }
}

fn auth_handler(handler: CallHandler) -> Result<AuthHandler, Error> {
    match handler {
        CallHandler::Auth(handler) => Ok(handler),
        _ => Err(Error::protocol(
            "authentication call returned an unexpected handler",
        )),
    }
}

fn check_charsets(charset_id: u16, ncharset_id: u16) -> Result<(), Error> {
    if !matches!(charset_id, CHARSET_ID_AL32UTF8 | CHARSET_ID_UTF8) {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "database character set id {charset_id} is not supported: relate needs AL32UTF8 or UTF8"
            ),
        ));
    }
    if !matches!(ncharset_id, CHARSET_ID_AL16UTF16 | CHARSET_ID_UTF8) {
        return Err(Error::new(
            ErrorKind::Unsupported,
            format!(
                "national character set id {ncharset_id} is not supported: relate needs AL16UTF16 or UTF8"
            ),
        ));
    }
    Ok(())
}

fn auth_mode(mode: AuthMode) -> u32 {
    match mode {
        AuthMode::Normal => AUTH_MODE_LOGON,
        AuthMode::Sysdba => AUTH_MODE_LOGON | AUTH_MODE_SYSDBA,
        AuthMode::Sysoper => AUTH_MODE_LOGON | AUTH_MODE_SYSOPER,
    }
}

fn decode_version(number: u32, is_new_format: bool) -> ServerVersion {
    let part = |shift: u32, mask: u32| ((number >> shift) & mask) as u8;
    if is_new_format {
        ServerVersion {
            major: part(VERSION_SHIFT_MAJOR, BYTE_MASK),
            minor: part(VERSION_SHIFT_MINOR_NEW, BYTE_MASK),
            update: part(VERSION_SHIFT_UPDATE, NIBBLE_MASK),
            release: part(VERSION_SHIFT_RELEASE_NEW, BYTE_MASK),
            patch: part(0, NIBBLE_MASK),
        }
    } else {
        ServerVersion {
            major: part(VERSION_SHIFT_MAJOR, BYTE_MASK),
            minor: part(VERSION_SHIFT_MINOR_OLD, NIBBLE_MASK),
            update: part(VERSION_SHIFT_UPDATE, NIBBLE_MASK),
            release: part(VERSION_SHIFT_RELEASE_OLD, NIBBLE_MASK),
            patch: part(0, NIBBLE_MASK),
        }
    }
}
