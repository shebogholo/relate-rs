use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use relate_common::{Error, Secret};
#[cfg(feature = "tls")]
use relate_common::{TlsConfig, TlsMode};

const DEFAULT_PORT: u16 = 1521;
const DEFAULT_TCPS_PORT: u16 = 2484;
const DRCP_SERVER_TYPE: &str = "pooled";
const PURITY_DEFAULT: u32 = 0;
const PURITY_NEW: u32 = 1;
const PURITY_SELF: u32 = 2;
#[cfg(not(feature = "tls"))]
const PLAINTEXT_MODE: &str = "disable";
const LOCAL_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "::1", "[::1]"];

fn is_local_host(host: &str) -> bool {
    LOCAL_HOSTS
        .iter()
        .any(|local| local.eq_ignore_ascii_case(host))
}
const DEFAULT_SDU: u32 = 8192;
const MIN_SDU: u32 = 512;
const MAX_SDU: u32 = 2_097_152;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(1);
const DEFAULT_PREFETCH_ROWS: u32 = 100;
const DEFAULT_ARRAY_SIZE: u32 = 100;
const DEFAULT_STATEMENT_CACHE_SIZE: usize = 100;
const DEFAULT_TIME_ZONE: &str = "+00:00";
const URL_SCHEME: &str = "oracle://";
const MILLIS_SUFFIX: &str = "ms";
const SECONDS_SUFFIX: &str = "s";
const MAX_ARRAY_SIZE: u32 = 100_000;
const DEFAULT_MAX_MESSAGE_SIZE: usize = 256 * 1024 * 1024;
const DEFAULT_MAX_VALUE_SIZE: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Protocol {
    #[default]
    Tcp,
    Tcps,
}

impl Protocol {
    fn parse(text: &str) -> Result<Self, Error> {
        match text.to_ascii_lowercase().as_str() {
            "tcp" => Ok(Self::Tcp),
            "tcps" => Ok(Self::Tcps),
            other => Err(Error::config(format!(
                "unsupported protocol {other:?}: use tcp or tcps"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Tcps => "tcps",
        }
    }

    fn default_port(self) -> u16 {
        match self {
            Self::Tcp => DEFAULT_PORT,
            Self::Tcps => DEFAULT_TCPS_PORT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}://{}:{}",
            self.protocol.as_str(),
            self.host,
            self.port
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    #[default]
    Normal,
    Sysdba,
    Sysoper,
}

#[derive(Clone)]
pub struct Config {
    pub(crate) addresses: Vec<Address>,
    pub(crate) service_name: Option<String>,
    pub(crate) sid: Option<String>,
    pub(crate) server_type: Option<String>,
    pub(crate) user: String,
    pub(crate) password: Secret,
    #[cfg(feature = "tls")]
    pub(crate) tls: TlsConfig,
    pub(crate) connect_timeout: Duration,
    pub(crate) statement_timeout: Option<Duration>,
    pub(crate) recovery_timeout: Duration,
    pub(crate) retry_count: u32,
    pub(crate) retry_delay: Duration,
    pub(crate) prefetch_rows: u32,
    pub(crate) array_size: u32,
    pub(crate) statement_cache_size: usize,
    pub(crate) time_zone: String,
    pub(crate) log_statements: bool,
    pub(crate) sdu: u32,
    pub(crate) max_message_size: usize,
    pub(crate) max_value_size: usize,
    pub(crate) auth_mode: AuthMode,
    pub(crate) edition: Option<String>,
    pub(crate) program: String,
    pub(crate) machine: String,
    pub(crate) os_user: String,
    pub(crate) driver_name: String,
    pub(crate) is_plaintext_allowed: bool,
    pub(crate) is_11g_verifier_allowed: Option<bool>,
    pub(crate) session_reset: SessionReset,
    pub(crate) connection_class: Option<String>,
    pub(crate) proxy_user: Option<String>,
    pub(crate) purity: Purity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Purity {
    #[default]
    Default,
    New,
    Reuse,
}

impl Purity {
    pub(crate) fn wire_value(self) -> u32 {
        match self {
            Self::Default => PURITY_DEFAULT,
            Self::New => PURITY_NEW,
            Self::Reuse => PURITY_SELF,
        }
    }

    fn descriptor_value(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::New => Some("NEW"),
            Self::Reuse => Some("SELF"),
        }
    }

    fn parse(value: &str) -> Result<Self, Error> {
        match value.to_ascii_lowercase().as_str() {
            "default" => Ok(Self::Default),
            "new" => Ok(Self::New),
            "self" | "reuse" => Ok(Self::Reuse),
            other => Err(Error::config(format!(
                "pool purity must be new or self, got {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionReset {
    None,
    #[default]
    Standard,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("addresses", &self.addresses)
            .field("service_name", &self.service_name)
            .field("sid", &self.sid)
            .field("user", &self.user)
            .field("password", &self.password)
            .field("connect_timeout", &self.connect_timeout)
            .field("statement_timeout", &self.statement_timeout)
            .field("recovery_timeout", &self.recovery_timeout)
            .field("prefetch_rows", &self.prefetch_rows)
            .field("array_size", &self.array_size)
            .field("statement_cache_size", &self.statement_cache_size)
            .field("log_statements", &self.log_statements)
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            addresses: Vec::new(),
            service_name: None,
            sid: None,
            server_type: None,
            user: String::new(),
            password: Secret::default(),
            #[cfg(feature = "tls")]
            tls: TlsConfig::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            statement_timeout: None,
            recovery_timeout: DEFAULT_RECOVERY_TIMEOUT,
            retry_count: 0,
            retry_delay: DEFAULT_RETRY_DELAY,
            prefetch_rows: DEFAULT_PREFETCH_ROWS,
            array_size: DEFAULT_ARRAY_SIZE,
            statement_cache_size: DEFAULT_STATEMENT_CACHE_SIZE,
            time_zone: DEFAULT_TIME_ZONE.to_owned(),
            log_statements: false,
            sdu: DEFAULT_SDU,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
            max_value_size: DEFAULT_MAX_VALUE_SIZE,
            auth_mode: AuthMode::Normal,
            edition: None,
            program: sanitize(&default_program()),
            machine: sanitize(&env_or("HOSTNAME", "COMPUTERNAME", "localhost")),
            os_user: sanitize(&env_or("USER", "USERNAME", "")),
            driver_name: format!("relate-oracle thn : {}", env!("CARGO_PKG_VERSION")),
            is_plaintext_allowed: false,
            is_11g_verifier_allowed: None,
            session_reset: SessionReset::Standard,
            connection_class: None,
            proxy_user: None,
            purity: Purity::Default,
        }
    }
}

impl Config {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn host(mut self, host: impl Into<String>, port: u16) -> Self {
        self.addresses.push(Address {
            host: host.into(),
            port,
            protocol: Protocol::Tcp,
        });
        self
    }

    pub fn address(mut self, address: Address) -> Self {
        self.addresses.push(address);
        self
    }

    pub fn service_name(mut self, service_name: impl Into<String>) -> Self {
        self.service_name = Some(service_name.into());
        self
    }

    pub fn sid(mut self, sid: impl Into<String>) -> Self {
        self.sid = Some(sid.into());
        self
    }

    pub fn user(mut self, user: impl Into<String>) -> Self {
        let (user, proxy) = split_proxy_user(&user.into());
        self.user = user;
        if proxy.is_some() {
            self.proxy_user = proxy;
        }
        self
    }

    pub fn proxy_user(mut self, target: impl Into<String>) -> Self {
        self.proxy_user = Some(target.into());
        self
    }

    pub fn get_proxy_user(&self) -> Option<&str> {
        self.proxy_user.as_deref()
    }

    pub fn password(mut self, password: impl Into<Secret>) -> Self {
        self.password = password.into();
        self
    }

    #[cfg(feature = "tls")]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = tls;
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn statement_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.statement_timeout = timeout;
        self
    }

    pub fn recovery_timeout(mut self, timeout: Duration) -> Self {
        self.recovery_timeout = timeout;
        self
    }

    pub fn retry(mut self, count: u32, delay: Duration) -> Self {
        self.retry_count = count;
        self.retry_delay = delay;
        self
    }

    pub fn prefetch_rows(mut self, rows: u32) -> Self {
        self.prefetch_rows = rows.min(MAX_ARRAY_SIZE);
        self
    }

    pub fn array_size(mut self, rows: u32) -> Self {
        self.array_size = rows.clamp(1, MAX_ARRAY_SIZE);
        self
    }

    pub fn statement_cache_size(mut self, size: usize) -> Self {
        self.statement_cache_size = size;
        self
    }

    pub fn time_zone(mut self, time_zone: impl Into<String>) -> Self {
        self.time_zone = time_zone.into();
        self
    }

    pub fn log_statements(mut self, enabled: bool) -> Self {
        self.log_statements = enabled;
        self
    }

    pub fn sdu(mut self, sdu: u32) -> Self {
        self.sdu = sdu.clamp(MIN_SDU, MAX_SDU);
        self
    }

    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.max_message_size = bytes;
        self
    }

    pub fn max_value_size(mut self, bytes: usize) -> Self {
        self.max_value_size = bytes;
        self
    }

    pub fn auth_mode(mut self, mode: AuthMode) -> Self {
        self.auth_mode = mode;
        self
    }

    pub fn edition(mut self, edition: impl Into<String>) -> Self {
        self.edition = Some(edition.into());
        self
    }

    pub fn get_user(&self) -> &str {
        &self.user
    }

    pub fn get_addresses(&self) -> &[Address] {
        &self.addresses
    }

    pub fn get_service_name(&self) -> Option<&str> {
        self.service_name.as_deref()
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.addresses.is_empty() {
            return Err(Error::config(
                "no database address configured: set a host and port",
            ));
        }
        if self.service_name.is_none() && self.sid.is_none() {
            return Err(Error::config("no service name or SID configured"));
        }
        if self.user.is_empty() {
            return Err(Error::config("no user configured"));
        }
        if self.max_value_size > self.max_message_size {
            return Err(Error::config(
                "max_value_size must not be larger than max_message_size",
            ));
        }
        if self.time_zone.contains('\'') {
            return Err(Error::config("time zone must not contain quotes"));
        }
        #[cfg(not(feature = "tls"))]
        if self
            .addresses
            .iter()
            .any(|address| address.protocol == Protocol::Tcps)
        {
            return Err(Error::config("tcps addresses need the tls feature"));
        }
        for address in &self.addresses {
            self.check_transport(address)?;
        }
        Ok(())
    }

    #[cfg(feature = "tls")]
    fn apply_tls_mode(&mut self, value: &str) -> Result<(), Error> {
        let mode = TlsMode::parse(value)?;
        if mode == TlsMode::Disable {
            self.is_plaintext_allowed = true;
        }
        self.tls.mode = Some(mode);
        Ok(())
    }

    #[cfg(not(feature = "tls"))]
    fn apply_tls_mode(&mut self, value: &str) -> Result<(), Error> {
        if value.eq_ignore_ascii_case(PLAINTEXT_MODE) {
            self.is_plaintext_allowed = true;
            return Ok(());
        }
        Err(Error::config(format!(
            "TLS mode {value:?} needs the tls feature; only {PLAINTEXT_MODE} is available without it"
        )))
    }

    pub fn drcp(mut self, connection_class: impl Into<String>) -> Self {
        self.server_type = Some(DRCP_SERVER_TYPE.to_owned());
        self.connection_class = Some(connection_class.into());
        self
    }

    pub fn purity(mut self, purity: Purity) -> Self {
        self.purity = purity;
        self
    }

    pub fn is_drcp(&self) -> bool {
        self.server_type
            .as_deref()
            .is_some_and(|server| server.eq_ignore_ascii_case(DRCP_SERVER_TYPE))
    }

    pub(crate) fn effective_purity(&self, is_pooled: bool) -> Purity {
        match (self.purity, self.is_drcp()) {
            (Purity::Default, true) if is_pooled => Purity::Reuse,
            (Purity::Default, true) => Purity::New,
            (purity, _) => purity,
        }
    }

    pub fn session_reset(mut self, reset: SessionReset) -> Self {
        self.session_reset = reset;
        self
    }

    pub fn allow_11g_verifier(mut self, is_allowed: bool) -> Self {
        self.is_11g_verifier_allowed = Some(is_allowed);
        self
    }

    pub(crate) fn check_verifier(&self, host: &str, verifier_type: u32) -> Result<(), Error> {
        if !crate::proto::auth::is_11g_verifier(verifier_type) {
            return Ok(());
        }
        let is_allowed = self
            .is_11g_verifier_allowed
            .unwrap_or_else(|| is_local_host(host));
        if !is_allowed {
            return Err(Error::new(
                relate_common::ErrorKind::Authentication,
                format!(
                    "{host} asked for the 11g SHA-1 password verifier, which is weak and may be a downgrade attack; \
                     set allow_11g_verifier=true only if this account really has no 12c verifier"
                ),
            ));
        }
        tracing::warn!(
            server = host,
            "authenticating with the legacy 11g SHA-1 password verifier"
        );
        Ok(())
    }

    pub fn allow_plaintext(mut self, is_allowed: bool) -> Self {
        self.is_plaintext_allowed = is_allowed;
        self
    }

    fn is_plaintext_permitted(&self) -> bool {
        #[cfg(feature = "tls")]
        if self.tls.mode == Some(TlsMode::Disable) {
            return true;
        }
        self.is_plaintext_allowed
    }

    pub(crate) fn check_transport(&self, address: &Address) -> Result<(), Error> {
        #[cfg(feature = "tls")]
        if address.protocol == Protocol::Tcp
            && matches!(
                self.tls.mode,
                Some(
                    TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull | TlsMode::Insecure
                )
            )
        {
            return Err(Error::config(format!(
                "{address} uses plain tcp but TLS mode {:?} was requested; Oracle cannot upgrade a plain connection, so use a tcps address",
                self.tls.mode.unwrap_or(TlsMode::VerifyFull)
            )));
        }
        if address.protocol == Protocol::Tcp
            && !is_local_host(&address.host)
            && !self.is_plaintext_permitted()
        {
            return Err(Error::config(format!(
                "{address} is a remote host reached over plain TCP; use a tcps address for TLS, \
                 or set tls=disable (allow_plaintext) to send credentials and data unencrypted"
            )));
        }
        Ok(())
    }

    #[cfg(feature = "tls")]
    pub(crate) fn tls_mode(&self, address: &Address) -> TlsMode {
        self.tls.mode.unwrap_or(match address.protocol {
            Protocol::Tcps => TlsMode::VerifyFull,
            Protocol::Tcp => TlsMode::Disable,
        })
    }

    pub(crate) fn connect_descriptor(&self, address: &Address, connection_id: &str) -> String {
        let mut parts = format!(
            "(DESCRIPTION=(ADDRESS=(PROTOCOL={})(HOST={})(PORT={}))",
            address.protocol.as_str(),
            address.host,
            address.port
        );
        if self.sdu != DEFAULT_SDU {
            parts.push_str(&format!("(SDU={})", self.sdu));
        }
        parts.push_str("(CONNECT_DATA=");
        if let Some(service) = &self.service_name {
            parts.push_str(&format!("(SERVICE_NAME={service})"));
        } else if let Some(sid) = &self.sid {
            parts.push_str(&format!("(SID={sid})"));
        }
        if let Some(server_type) = &self.server_type {
            parts.push_str(&format!("(SERVER={server_type})"));
        }
        if self.is_drcp() {
            if let Some(class) = &self.connection_class {
                parts.push_str(&format!("(POOL_CONNECTION_CLASS={class})"));
            }
            if let Some(purity) = self.purity.descriptor_value() {
                parts.push_str(&format!("(POOL_PURITY={purity})"));
            }
        }
        parts.push_str(&format!(
            "(CID=(PROGRAM={})(HOST={})(USER={}))(CONNECTION_ID={connection_id}))",
            self.program, self.machine, self.os_user
        ));
        if address.protocol == Protocol::Tcps {
            parts.push_str("(SECURITY=(SSL_SERVER_DN_MATCH=ON))");
        }
        parts.push(')');
        parts
    }

    fn apply_parameter(&mut self, key: &str, value: &str) -> Result<(), Error> {
        match key.to_ascii_lowercase().as_str() {
            "connect_timeout" | "transport_connect_timeout" => {
                self.connect_timeout = parse_duration(value)?
            }
            "statement_timeout" | "call_timeout" => {
                self.statement_timeout = Some(parse_duration(value)?)
            }
            "recovery_timeout" => self.recovery_timeout = parse_duration(value)?,
            "retry_count" => self.retry_count = parse_number(key, value)?,
            "retry_delay" => self.retry_delay = parse_duration(value)?,
            "prefetch_rows" => {
                self.prefetch_rows = parse_number::<u32>(key, value)?.min(MAX_ARRAY_SIZE)
            }
            "array_size" => {
                self.array_size = parse_number::<u32>(key, value)?.clamp(1, MAX_ARRAY_SIZE)
            }
            "statement_cache_size" => self.statement_cache_size = parse_number(key, value)?,
            "time_zone" => self.time_zone = value.to_owned(),
            "log_statements" => self.log_statements = parse_bool(key, value)?,
            "sdu" => self.sdu = parse_number::<u32>(key, value)?.clamp(MIN_SDU, MAX_SDU),
            "edition" => self.edition = Some(value.to_owned()),
            "max_message_size" => self.max_message_size = parse_number(key, value)?,
            "max_value_size" => self.max_value_size = parse_number(key, value)?,
            "server" | "server_type" => self.server_type = Some(value.to_owned()),
            "mode" => self.auth_mode = parse_auth_mode(value)?,
            "protocol" => {
                let protocol = Protocol::parse(value)?;
                self.addresses
                    .iter_mut()
                    .for_each(|address| address.protocol = protocol);
            }
            "tls" | "ssl_mode" | "sslmode" | "tls_mode" => self.apply_tls_mode(value)?,
            "allow_plaintext" => self.is_plaintext_allowed = parse_bool(key, value)?,
            "allow_11g_verifier" => self.is_11g_verifier_allowed = Some(parse_bool(key, value)?),
            "pool_connection_class" | "cclass" => self.connection_class = Some(value.to_owned()),
            "pool_purity" | "purity" => self.purity = Purity::parse(value)?,
            "session_reset" => {
                self.session_reset = match value.to_ascii_lowercase().as_str() {
                    "none" => SessionReset::None,
                    "standard" => SessionReset::Standard,
                    _ => {
                        return Err(Error::config(format!(
                            "session_reset must be none or standard, got {value:?}"
                        )));
                    }
                }
            }
            #[cfg(feature = "tls")]
            "tls_root_certificates" | "sslrootcert" | "ssl_root_certificates" => {
                self.tls.root_certificates = Some(value.into());
            }
            #[cfg(feature = "tls")]
            "tls_client_certificate" | "sslcert" => {
                self.tls.client_certificate = Some(value.into())
            }
            #[cfg(feature = "tls")]
            "tls_client_key" | "sslkey" => self.tls.client_key = Some(value.into()),
            #[cfg(feature = "tls")]
            "tls_server_name" => self.tls.server_name = Some(value.to_owned()),
            other => {
                return Err(Error::config(format!(
                    "unknown connection parameter {other:?}"
                )));
            }
        }
        Ok(())
    }
}

fn parse_duration(text: &str) -> Result<Duration, Error> {
    let invalid = || {
        Error::config(format!(
            "invalid duration {text:?}: use seconds, or a value ending in ms or s"
        ))
    };
    let text = text.trim();
    if let Some(millis) = text.strip_suffix(MILLIS_SUFFIX) {
        return millis
            .trim()
            .parse()
            .map(Duration::from_millis)
            .map_err(|_| invalid());
    }
    let seconds = text.strip_suffix(SECONDS_SUFFIX).unwrap_or(text).trim();
    let value: f64 = seconds.parse().map_err(|_| invalid())?;
    Duration::try_from_secs_f64(value).map_err(|_| invalid())
}

fn parse_number<T: FromStr>(key: &str, text: &str) -> Result<T, Error> {
    text.trim().parse().map_err(|_| {
        Error::config(format!(
            "parameter {key} must be a non-negative whole number, got {text:?}"
        ))
    })
}

fn parse_bool(key: &str, text: &str) -> Result<bool, Error> {
    match text.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(Error::config(format!(
            "parameter {key} must be true or false, got {text:?}"
        ))),
    }
}

fn parse_auth_mode(text: &str) -> Result<AuthMode, Error> {
    match text.to_ascii_lowercase().as_str() {
        "normal" | "default" => Ok(AuthMode::Normal),
        "sysdba" => Ok(AuthMode::Sysdba),
        "sysoper" => Ok(AuthMode::Sysoper),
        other => Err(Error::config(format!(
            "unknown authentication mode {other:?}"
        ))),
    }
}

fn default_program() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "relate".to_owned())
}

fn env_or(primary: &str, secondary: &str, fallback: &str) -> String {
    std::env::var(primary)
        .or_else(|_| std::env::var(secondary))
        .unwrap_or_else(|_| fallback.to_owned())
}

fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, '(' | ')' | '='))
        .collect()
}

fn percent_decode(text: &str) -> Result<String, Error> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hex = text
                .get(index + 1..index + 3)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| Error::config("invalid percent-encoding in connection string"))?;
            out.push(hex);
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| Error::config("connection string is not valid UTF-8 after decoding"))
}

fn split_proxy_user(text: &str) -> (String, Option<String>) {
    match (text.find('['), text.strip_suffix(']')) {
        (Some(start), Some(trimmed)) if start > 0 => (
            text.get(..start).unwrap_or_default().to_owned(),
            trimmed
                .get(start + 1..)
                .map(str::to_owned)
                .filter(|proxy| !proxy.is_empty()),
        ),
        _ => (text.to_owned(), None),
    }
}

impl FromStr for Config {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let mut config = Self::default();
        if text.starts_with('(') {
            descriptor::apply(&mut config, text)?;
            return Ok(config);
        }
        let (body, credentials) = split_credentials(text)?;
        if let Some((user, password)) = credentials {
            let (user, proxy) = split_proxy_user(&user);
            config.user = user;
            config.proxy_user = proxy;
            if let Some(password) = password {
                config.password = Secret::new(password);
            }
        }
        parse_easy_connect(&mut config, body)?;
        Ok(config)
    }
}

type Credentials = Option<(String, Option<String>)>;

fn split_credentials(text: &str) -> Result<(&str, Credentials), Error> {
    let (is_url, rest) = match text.strip_prefix(URL_SCHEME) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let Some(at) = rest.rfind('@') else {
        return Ok((rest, None));
    };
    let (userinfo, body) = (
        rest.get(..at).unwrap_or_default(),
        rest.get(at + 1..).unwrap_or_default(),
    );
    let separator = if is_url { ':' } else { '/' };
    let credentials = match userinfo.split_once(separator) {
        Some((user, password)) => (percent_decode(user)?, Some(percent_decode(password)?)),
        None => (percent_decode(userinfo)?, None),
    };
    Ok((body, Some(credentials)))
}

fn parse_easy_connect(config: &mut Config, text: &str) -> Result<(), Error> {
    let (text, query) = match text.split_once('?') {
        Some((text, query)) => (text, Some(query)),
        None => (text, None),
    };
    let (protocol, text) = match text.split_once("://") {
        Some((scheme, rest)) => (Protocol::parse(scheme)?, rest),
        None => (Protocol::Tcp, text),
    };
    let (host_port, service) = match text.split_once('/') {
        Some((host_port, service)) => (host_port, Some(service)),
        None => (text, None),
    };
    for entry in host_port.split(',').filter(|entry| !entry.is_empty()) {
        config.addresses.push(parse_host_port(entry, protocol)?);
    }
    if let Some(service) = service.filter(|service| !service.is_empty()) {
        let (service, server_type) = match service.split_once(':') {
            Some((service, server_type)) => (service, Some(server_type)),
            None => (service, None),
        };
        config.service_name = Some(service.to_owned());
        config.server_type = server_type.map(str::to_owned);
    }
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| Error::config(format!("connection parameter {pair:?} has no value")))?;
        config.apply_parameter(key, &percent_decode(value)?)?;
    }
    Ok(())
}

fn parse_host_port(entry: &str, protocol: Protocol) -> Result<Address, Error> {
    let (host, port) = if let Some(rest) = entry.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| Error::config(format!("unterminated IPv6 address in {entry:?}")))?;
        (host, after.strip_prefix(':'))
    } else {
        match entry.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (entry, None),
        }
    };
    let port = match port {
        Some(port) => port
            .parse()
            .map_err(|_| Error::config(format!("invalid port {port:?} in {entry:?}")))?,
        None => protocol.default_port(),
    };
    if host.is_empty() {
        return Err(Error::config(format!("missing host in {entry:?}")));
    }
    Ok(Address {
        host: host.to_owned(),
        port,
        protocol,
    })
}

mod descriptor {
    use super::{Address, Config, Error, Protocol, parse_duration, parse_number};

    const MAX_DEPTH: usize = 32;

    #[derive(Debug)]
    enum Node {
        Text(String, String),
        Group(String, Vec<Node>),
    }

    pub fn apply(config: &mut Config, text: &str) -> Result<(), Error> {
        let chars: Vec<char> = text.chars().collect();
        let mut position = 0;
        let mut nodes = Vec::new();
        while position < chars.len() {
            skip_space(&chars, &mut position);
            if position >= chars.len() {
                break;
            }
            nodes.push(parse_node(&chars, &mut position, 0)?);
        }
        for node in &nodes {
            visit(config, node)?;
        }
        Ok(())
    }

    fn skip_space(chars: &[char], position: &mut usize) {
        while chars.get(*position).is_some_and(|ch| ch.is_whitespace()) {
            *position += 1;
        }
    }

    fn expect(chars: &[char], position: &mut usize, expected: char) -> Result<(), Error> {
        skip_space(chars, position);
        if chars.get(*position) == Some(&expected) {
            *position += 1;
            Ok(())
        } else {
            Err(Error::config(format!(
                "connect descriptor: expected {expected:?} at offset {position}"
            )))
        }
    }

    fn parse_node(chars: &[char], position: &mut usize, depth: usize) -> Result<Node, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::config("connect descriptor is nested too deeply"));
        }
        expect(chars, position, '(')?;
        let key = take_until(chars, position, &['=', '(', ')'])
            .trim()
            .to_ascii_uppercase();
        expect(chars, position, '=')?;
        skip_space(chars, position);
        if chars.get(*position) == Some(&'(') {
            let mut children = Vec::new();
            while chars.get(*position) == Some(&'(') {
                children.push(parse_node(chars, position, depth + 1)?);
                skip_space(chars, position);
            }
            expect(chars, position, ')')?;
            return Ok(Node::Group(key, children));
        }
        let value = take_until(chars, position, &[')']).trim().to_owned();
        expect(chars, position, ')')?;
        Ok(Node::Text(key, value))
    }

    fn take_until(chars: &[char], position: &mut usize, stops: &[char]) -> String {
        let start = *position;
        while chars.get(*position).is_some_and(|ch| !stops.contains(ch)) {
            *position += 1;
        }
        chars
            .get(start..*position)
            .unwrap_or_default()
            .iter()
            .collect()
    }

    fn visit(config: &mut Config, node: &Node) -> Result<(), Error> {
        match node {
            Node::Group(key, children) if key == "ADDRESS" => {
                config.addresses.push(address(children)?)
            }
            Node::Group(_, children) => {
                for child in children {
                    visit(config, child)?;
                }
            }
            Node::Text(key, value) => apply_text(config, key, value)?,
        }
        Ok(())
    }

    fn apply_text(config: &mut Config, key: &str, value: &str) -> Result<(), Error> {
        match key {
            "SERVICE_NAME" => config.service_name = Some(value.to_owned()),
            "SID" => config.sid = Some(value.to_owned()),
            "SERVER" => config.server_type = Some(value.to_ascii_lowercase()),
            "POOL_CONNECTION_CLASS" => config.connection_class = Some(value.to_owned()),
            "POOL_PURITY" => config.purity = super::Purity::parse(value)?,
            "RETRY_COUNT" => config.retry_count = parse_number(key, value)?,
            "RETRY_DELAY" => config.retry_delay = parse_duration(value)?,
            "TRANSPORT_CONNECT_TIMEOUT" | "CONNECT_TIMEOUT" => {
                config.connect_timeout = parse_duration(value)?
            }
            "SDU" => config.sdu = parse_number(key, value)?,
            _ => {}
        }
        Ok(())
    }

    fn address(children: &[Node]) -> Result<Address, Error> {
        let mut host = None;
        let mut port = None;
        let mut protocol = Protocol::Tcp;
        for child in children {
            if let Node::Text(key, value) = child {
                match key.as_str() {
                    "HOST" => host = Some(value.clone()),
                    "PORT" => port = Some(parse_number::<u16>(key, value)?),
                    "PROTOCOL" => protocol = Protocol::parse(value)?,
                    _ => {}
                }
            }
        }
        Ok(Address {
            host: host.ok_or_else(|| Error::config("connect descriptor ADDRESS has no HOST"))?,
            port: port.unwrap_or_else(|| protocol.default_port()),
            protocol,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parseUrl_when_credentialsAndParametersGiven() {
        let config: Config = "oracle://app:p%40ss@db.example.com:1522/FREEPDB1?prefetch_rows=10&statement_timeout=500ms"
            .parse()
            .unwrap();

        assert_eq!(config.user, "app");
        assert_eq!(config.password.expose(), "p@ss");
        assert_eq!(config.addresses[0].host, "db.example.com");
        assert_eq!(config.addresses[0].port, 1522);
        assert_eq!(config.service_name.as_deref(), Some("FREEPDB1"));
        assert_eq!(config.prefetch_rows, 10);
        assert_eq!(config.statement_timeout, Some(Duration::from_millis(500)));
    }

    #[test]
    fn should_parseEasyConnect_when_tcpsAndMultipleHosts() {
        let config: Config = "scott/tiger@tcps://h1:2484,h2/orclpdb:pooled"
            .parse()
            .unwrap();

        assert_eq!(config.addresses.len(), 2);
        assert_eq!(config.addresses[1].port, DEFAULT_TCPS_PORT);
        assert_eq!(config.addresses[0].protocol, Protocol::Tcps);
        assert_eq!(config.server_type.as_deref(), Some("pooled"));
        assert_eq!(config.password.expose(), "tiger");
    }

    #[test]
    fn should_parseDescriptor_when_addressListGiven() {
        let text = "(DESCRIPTION=(RETRY_COUNT=3)(ADDRESS_LIST=(ADDRESS=(PROTOCOL=TCP)(HOST=a)(PORT=1521))(ADDRESS=(PROTOCOL=tcps)(HOST=b)(PORT=2484)))(CONNECT_DATA=(SERVICE_NAME=svc)))";

        let config: Config = text.parse().unwrap();

        assert_eq!(config.addresses.len(), 2);
        assert_eq!(config.addresses[1].protocol, Protocol::Tcps);
        assert_eq!(config.retry_count, 3);
        assert_eq!(config.service_name.as_deref(), Some("svc"));
    }

    #[test]
    fn should_rejectUnknownParameter_when_parsing() {
        assert!("oracle://u:p@h/s?nonsense=1".parse::<Config>().is_err());
        assert!("(DESCRIPTION=(ADDRESS=(HOST=a)".parse::<Config>().is_err());
    }

    #[test]
    fn should_hidePassword_when_debugPrinted() {
        let config: Config = "oracle://u:secret@h/s".parse().unwrap();

        assert!(!format!("{config:?}").contains("secret"));
    }

    #[test]
    fn should_describePoolClassAndPurity_when_drcpEnabled() {
        let config = Config::new()
            .host("localhost", 1521)
            .service_name("svc")
            .user("u")
            .drcp("APP")
            .purity(Purity::Reuse);

        let descriptor = config.connect_descriptor(&config.addresses[0], "id");

        assert!(descriptor.contains("(SERVER=pooled)"), "{descriptor}");
        assert!(
            descriptor.contains("(POOL_CONNECTION_CLASS=APP)"),
            "{descriptor}"
        );
        assert!(descriptor.contains("(POOL_PURITY=SELF)"), "{descriptor}");
        assert_eq!(config.effective_purity(false), Purity::Reuse);
        assert_eq!(
            Config::new().drcp("A").effective_purity(true),
            Purity::Reuse
        );
        assert_eq!(Config::new().drcp("A").effective_purity(false), Purity::New);
    }

    #[test]
    fn should_refuse11gVerifier_when_hostIsRemoteAndNotAllowed() {
        use crate::proto::constants::{VERIFIER_TYPE_11G_1, VERIFIER_TYPE_12C};
        let config = Config::new();

        let remote = config.check_verifier("db.example.com", VERIFIER_TYPE_11G_1);
        let allowed = config
            .clone()
            .allow_11g_verifier(true)
            .check_verifier("db.example.com", VERIFIER_TYPE_11G_1);
        let local = config.check_verifier("localhost", VERIFIER_TYPE_11G_1);
        let modern = config.check_verifier("db.example.com", VERIFIER_TYPE_12C);

        assert_eq!(
            remote.unwrap_err().kind(),
            relate_common::ErrorKind::Authentication
        );
        assert!(allowed.is_ok());
        assert!(local.is_ok());
        assert!(modern.is_ok());
    }

    #[cfg(feature = "tls")]
    #[test]
    fn should_refuseTcpAddress_when_tlsExplicitlyRequired() {
        let config: Config = "oracle://u:p@localhost:1521/svc?tls=verify-full"
            .parse()
            .unwrap();
        let tcps: Config = "u/p@tcps://localhost:2484/svc?tls=verify-full"
            .parse()
            .unwrap();

        assert_eq!(
            config.validate().unwrap_err().kind(),
            relate_common::ErrorKind::Config
        );
        assert!(tcps.validate().is_ok());
    }

    #[test]
    fn should_splitProxyTarget_when_userHasBrackets() {
        let parsed: Config = "oracle://app%5Bhr%5D:pw@localhost:1521/svc"
            .parse()
            .unwrap();
        let easy: Config = "app[hr]/pw@localhost:1521/svc".parse().unwrap();
        let built = Config::new().user("app[hr]");

        for config in [parsed, easy, built] {
            assert_eq!(config.get_user(), "app");
            assert_eq!(config.get_proxy_user(), Some("hr"));
        }
    }

    #[test]
    fn should_refusePlainTcp_when_hostIsRemote() {
        let config: Config = "oracle://u:p@db.example.com:1521/svc".parse().unwrap();

        let error = config.validate().unwrap_err();

        assert_eq!(error.kind(), relate_common::ErrorKind::Config);
        assert!(error.to_string().contains("tcps"), "{error}");
    }

    #[test]
    fn should_allowPlainTcp_when_hostIsLocal() {
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let config: Config = format!("oracle://u:p@{host}:1521/svc").parse().unwrap();

            assert!(config.validate().is_ok(), "{host}");
        }
    }

    #[test]
    fn should_allowPlainTcp_when_explicitlyOptedOut() {
        let by_url: Config = "oracle://u:p@db.example.com:1521/svc?tls=disable"
            .parse()
            .unwrap();
        let by_builder = Config::new()
            .host("db.example.com", 1521)
            .service_name("svc")
            .user("u")
            .allow_plaintext(true);

        assert!(by_url.validate().is_ok());
        assert!(by_builder.validate().is_ok());
    }

    #[cfg(feature = "tls")]
    #[test]
    fn should_allowRemoteHost_when_addressUsesTcps() {
        let config: Config = "u/p@tcps://db.example.com:2484/svc".parse().unwrap();

        assert!(config.validate().is_ok());
    }

    #[test]
    fn should_buildConnectDescriptor_when_serviceConfigured() {
        let config = Config::new().host("db", 1521).service_name("svc").user("u");

        let descriptor = config.connect_descriptor(&config.addresses[0], "abc");

        assert!(descriptor.starts_with("(DESCRIPTION=(ADDRESS=(PROTOCOL=tcp)(HOST=db)(PORT=1521))(CONNECT_DATA=(SERVICE_NAME=svc)"));
        assert!(descriptor.ends_with("(CONNECTION_ID=abc)))"));
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_parsingArbitraryText(text: String) {
            let _ = text.parse::<Config>();
        }
    }
}
