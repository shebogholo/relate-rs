use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use relate_common::{Error, Secret};
#[cfg(feature = "tls")]
use relate_common::{TlsConfig, TlsMode};

const DEFAULT_PORT: u16 = 5432;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_STATEMENT_CACHE_SIZE: usize = 100;
const DEFAULT_MAX_MESSAGE_LEN: usize = 256 * 1024 * 1024;
const DEFAULT_FETCH_SIZE: u32 = 1_000;
const DEFAULT_MAX_QUEUED_NOTIFICATIONS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Tcp(String),
    Unix(PathBuf),
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(name) => f.write_str(name),
            Self::Unix(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionReset {
    None,
    Standard,
    DiscardAll,
}

impl SessionReset {
    pub(crate) fn sql(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Standard => Some(STANDARD_RESET_SQL),
            Self::DiscardAll => Some("DISCARD ALL"),
        }
    }
}

const STANDARD_RESET_SQL: &str = "CLOSE ALL; SET SESSION AUTHORIZATION DEFAULT; RESET ALL; UNLISTEN *; \
     SELECT pg_advisory_unlock_all(); DISCARD PLANS; DISCARD TEMP; DISCARD SEQUENCES";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelBinding {
    Disable,
    Prefer,
    Require,
}

#[derive(Clone)]
pub struct Config {
    pub(crate) hosts: Vec<Host>,
    pub(crate) ports: Vec<u16>,
    pub(crate) user: String,
    pub(crate) password: Option<Secret>,
    pub(crate) database: Option<String>,
    pub(crate) application_name: Option<String>,
    pub(crate) options: Option<String>,
    #[cfg(feature = "tls")]
    pub(crate) tls: TlsConfig,
    pub(crate) direct_tls: bool,
    pub(crate) channel_binding: ChannelBinding,
    pub(crate) allow_cleartext_over_plain: bool,
    pub(crate) connect_timeout: Duration,
    pub(crate) statement_timeout: Option<Duration>,
    pub(crate) recovery_timeout: Duration,
    pub(crate) statement_cache_size: usize,
    pub(crate) max_message_len: usize,
    pub(crate) fetch_size: u32,
    pub(crate) max_queued_notifications: usize,
    pub(crate) log_statements: bool,
    pub(crate) keepalive: bool,
    pub(crate) session_reset: SessionReset,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    pub fn new() -> Self {
        Self {
            hosts: Vec::new(),
            ports: Vec::new(),
            user: String::new(),
            password: None,
            database: None,
            application_name: None,
            options: None,
            #[cfg(feature = "tls")]
            tls: TlsConfig::default(),
            direct_tls: false,
            channel_binding: ChannelBinding::Prefer,
            allow_cleartext_over_plain: false,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            statement_timeout: None,
            recovery_timeout: DEFAULT_RECOVERY_TIMEOUT,
            statement_cache_size: DEFAULT_STATEMENT_CACHE_SIZE,
            max_message_len: DEFAULT_MAX_MESSAGE_LEN,
            fetch_size: DEFAULT_FETCH_SIZE,
            max_queued_notifications: DEFAULT_MAX_QUEUED_NOTIFICATIONS,
            log_statements: false,
            keepalive: true,
            session_reset: SessionReset::Standard,
        }
    }

    pub fn host(mut self, host: impl Into<String>) -> Self {
        let host = host.into();
        self.hosts.push(if host.starts_with('/') {
            Host::Unix(PathBuf::from(host))
        } else {
            Host::Tcp(host)
        });
        self
    }

    pub fn port(mut self, port: u16) -> Self {
        self.ports.push(port);
        self
    }

    pub fn user(mut self, user: impl Into<String>) -> Self {
        self.user = user.into();
        self
    }

    pub fn password(mut self, password: impl Into<Secret>) -> Self {
        self.password = Some(password.into());
        self
    }

    pub fn database(mut self, database: impl Into<String>) -> Self {
        self.database = Some(database.into());
        self
    }

    pub fn application_name(mut self, name: impl Into<String>) -> Self {
        self.application_name = Some(name.into());
        self
    }

    pub fn options(mut self, options: impl Into<String>) -> Self {
        self.options = Some(options.into());
        self
    }

    #[cfg(feature = "tls")]
    pub fn tls_mode(mut self, mode: TlsMode) -> Self {
        self.tls.mode = Some(mode);
        self
    }

    #[cfg(feature = "tls")]
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = tls;
        self
    }

    pub fn direct_tls(mut self, is_direct: bool) -> Self {
        self.direct_tls = is_direct;
        self
    }

    pub fn channel_binding(mut self, binding: ChannelBinding) -> Self {
        self.channel_binding = binding;
        self
    }

    pub fn allow_cleartext_over_plain(mut self, is_allowed: bool) -> Self {
        self.allow_cleartext_over_plain = is_allowed;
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

    pub fn statement_cache_size(mut self, size: usize) -> Self {
        self.statement_cache_size = size;
        self
    }

    pub fn max_message_len(mut self, len: usize) -> Self {
        self.max_message_len = len;
        self
    }

    pub fn fetch_size(mut self, rows: u32) -> Self {
        self.fetch_size = rows.max(1);
        self
    }

    pub fn max_queued_notifications(mut self, count: usize) -> Self {
        self.max_queued_notifications = count;
        self
    }

    pub fn log_statements(mut self, is_enabled: bool) -> Self {
        self.log_statements = is_enabled;
        self
    }

    pub fn keepalive(mut self, is_enabled: bool) -> Self {
        self.keepalive = is_enabled;
        self
    }

    pub fn session_reset(mut self, reset: SessionReset) -> Self {
        self.session_reset = reset;
        self
    }

    pub fn get_user(&self) -> &str {
        &self.user
    }

    pub fn get_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    pub fn get_hosts(&self) -> &[Host] {
        &self.hosts
    }

    pub(crate) fn targets(&self) -> Result<Vec<(Host, u16)>, Error> {
        let hosts = if self.hosts.is_empty() {
            vec![Host::Tcp("localhost".to_owned())]
        } else {
            self.hosts.clone()
        };
        let ports = match self.ports.len() {
            0 => vec![DEFAULT_PORT; hosts.len()],
            1 => vec![self.ports.first().copied().unwrap_or(DEFAULT_PORT); hosts.len()],
            n if n == hosts.len() => self.ports.clone(),
            n => {
                return Err(Error::config(format!(
                    "{n} ports were given for {} hosts; give one port or one per host",
                    hosts.len()
                )));
            }
        };
        Ok(hosts.into_iter().zip(ports).collect())
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.user.is_empty() {
            return Err(Error::config("a user name is required"));
        }
        Ok(())
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Config");
        out.field("hosts", &self.hosts)
            .field("ports", &self.ports)
            .field("user", &self.user)
            .field("password", &self.password)
            .field("database", &self.database)
            .field("application_name", &self.application_name);
        #[cfg(feature = "tls")]
        out.field("tls", &self.tls);
        out.field("channel_binding", &self.channel_binding)
            .field("connect_timeout", &self.connect_timeout)
            .field("statement_timeout", &self.statement_timeout)
            .field("recovery_timeout", &self.recovery_timeout)
            .field("statement_cache_size", &self.statement_cache_size)
            .finish_non_exhaustive()
    }
}

impl FromStr for Config {
    type Err = Error;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        let rest = url
            .strip_prefix("postgresql://")
            .or_else(|| url.strip_prefix("postgres://"))
            .ok_or_else(|| {
                Error::config("connection URL must start with postgres:// or postgresql://")
            })?;
        let (rest, query) = match rest.split_once('?') {
            Some((rest, query)) => (rest, Some(query)),
            None => (rest, None),
        };
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, Some(path)),
            None => (rest, None),
        };
        let mut config = Self::new();
        let hosts = match authority.rsplit_once('@') {
            Some((credentials, hosts)) => {
                apply_credentials(&mut config, credentials)?;
                hosts
            }
            None => authority,
        };
        apply_hosts(&mut config, hosts)?;
        if let Some(database) = path.filter(|path| !path.is_empty()) {
            config.database = Some(percent_decode(database)?);
        }
        for pair in query
            .unwrap_or_default()
            .split('&')
            .filter(|pair| !pair.is_empty())
        {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            apply_parameter(&mut config, &percent_decode(key)?, &percent_decode(value)?)?;
        }
        Ok(config)
    }
}

fn apply_credentials(config: &mut Config, credentials: &str) -> Result<(), Error> {
    match credentials.split_once(':') {
        Some((user, password)) => {
            config.user = percent_decode(user)?;
            config.password = Some(Secret::new(percent_decode(password)?));
        }
        None => config.user = percent_decode(credentials)?,
    }
    Ok(())
}

fn apply_hosts(config: &mut Config, hosts: &str) -> Result<(), Error> {
    for entry in hosts.split(',').filter(|entry| !entry.is_empty()) {
        let (host, port) = split_host_port(entry)?;
        if !host.is_empty() {
            config.hosts.push(Host::Tcp(percent_decode(host)?));
        }
        if let Some(port) = port {
            config.ports.push(port);
        }
    }
    Ok(())
}

fn split_host_port(entry: &str) -> Result<(&str, Option<u16>), Error> {
    let parse_port = |text: &str| {
        text.parse::<u16>()
            .map_err(|_| Error::config(format!("invalid port {text:?} in connection URL")))
    };
    if let Some(bracketed) = entry.strip_prefix('[') {
        let (host, after) = bracketed
            .split_once(']')
            .ok_or_else(|| Error::config("unterminated IPv6 address in connection URL"))?;
        let port = after.strip_prefix(':').map(parse_port).transpose()?;
        return Ok((host, port));
    }
    match entry.rsplit_once(':') {
        Some((host, port)) => Ok((host, Some(parse_port(port)?))),
        None => Ok((entry, None)),
    }
}

fn parse_bool(key: &str, value: &str) -> Result<bool, Error> {
    match value {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(Error::config(format!(
            "parameter {key} expects true or false, got {value:?}"
        ))),
    }
}

fn parse_number<T: FromStr>(key: &str, value: &str) -> Result<T, Error> {
    value
        .parse()
        .map_err(|_| Error::config(format!("parameter {key} expects a number, got {value:?}")))
}

fn apply_parameter(config: &mut Config, key: &str, value: &str) -> Result<(), Error> {
    match key {
        "host" => {
            config.hosts.push(if value.starts_with('/') {
                Host::Unix(PathBuf::from(value))
            } else {
                Host::Tcp(value.to_owned())
            });
        }
        "port" => config.ports.push(parse_number(key, value)?),
        "user" => config.user = value.to_owned(),
        "password" => config.password = Some(Secret::new(value)),
        "dbname" => config.database = Some(value.to_owned()),
        "application_name" => config.application_name = Some(value.to_owned()),
        "options" => config.options = Some(value.to_owned()),
        "connect_timeout" => {
            config.connect_timeout = Duration::from_secs(parse_number(key, value)?)
        }
        "statement_timeout" => {
            config.statement_timeout = Some(Duration::from_millis(parse_number(key, value)?));
        }
        "recovery_timeout" => {
            config.recovery_timeout = Duration::from_millis(parse_number(key, value)?)
        }
        "statement_cache_size" => config.statement_cache_size = parse_number(key, value)?,
        "fetch_size" => config.fetch_size = parse_number::<u32>(key, value)?.max(1),
        "log_statements" => config.log_statements = parse_bool(key, value)?,
        "keepalives" => config.keepalive = parse_bool(key, value)?,
        "channel_binding" => {
            config.channel_binding = match value {
                "disable" => ChannelBinding::Disable,
                "prefer" => ChannelBinding::Prefer,
                "require" => ChannelBinding::Require,
                _ => return Err(Error::config(format!("unknown channel_binding {value:?}"))),
            };
        }
        "sslnegotiation" => config.direct_tls = value == "direct",
        "session_reset" => {
            config.session_reset = match value {
                "none" => SessionReset::None,
                "standard" => SessionReset::Standard,
                "discard_all" => SessionReset::DiscardAll,
                _ => {
                    return Err(Error::config(format!(
                        "unknown session_reset {value:?}: use none, standard or discard_all"
                    )));
                }
            };
        }
        #[cfg(feature = "tls")]
        "sslmode" => config.tls.mode = Some(TlsMode::parse(value)?),
        #[cfg(feature = "tls")]
        "sslrootcert" if value == "system" => config.tls.use_native_roots = true,
        #[cfg(feature = "tls")]
        "sslrootcert" => config.tls.root_certificates = Some(PathBuf::from(value)),
        #[cfg(feature = "tls")]
        "sslcert" => config.tls.client_certificate = Some(PathBuf::from(value)),
        #[cfg(feature = "tls")]
        "sslkey" => config.tls.client_key = Some(PathBuf::from(value)),
        #[cfg(not(feature = "tls"))]
        "sslmode" if value == "disable" => {}
        other => {
            return Err(Error::config(format!(
                "unknown connection parameter {other:?}"
            )));
        }
    }
    Ok(())
}

fn percent_decode(input: &str) -> Result<String, Error> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hex = bytes
                .get(index + 1..index + 3)
                .and_then(|pair| std::str::from_utf8(pair).ok())
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| Error::config("invalid percent-encoding in connection URL"))?;
            out.push(hex);
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| Error::config("connection URL is not valid UTF-8 after decoding"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parseAllParts_when_urlIsComplete() {
        let config: Config = "postgres://app%40corp:p%3Ass@db1:5433,db2:5434/orders?application_name=svc&statement_cache_size=10"
            .parse()
            .unwrap();

        assert_eq!(config.user, "app@corp");
        assert_eq!(config.password.as_ref().unwrap().expose(), "p:ss");
        assert_eq!(config.database.as_deref(), Some("orders"));
        assert_eq!(
            config.targets().unwrap(),
            vec![
                (Host::Tcp("db1".into()), 5433),
                (Host::Tcp("db2".into()), 5434)
            ]
        );
        assert_eq!(config.application_name.as_deref(), Some("svc"));
        assert_eq!(config.statement_cache_size, 10);
    }

    #[test]
    fn should_hidePassword_when_debugPrinted() {
        let config: Config = "postgres://app:topsecret@db/x".parse().unwrap();

        let printed = format!("{config:?}");

        assert!(!printed.contains("topsecret"));
    }

    #[test]
    fn should_rejectUrl_when_parameterUnknown() {
        assert!("postgres://u@h/d?bogus=1".parse::<Config>().is_err());
        assert!("mysql://u@h/d".parse::<Config>().is_err());
        assert!("postgres://u@h:notaport/d".parse::<Config>().is_err());
    }

    #[test]
    fn should_parseIpv6AndUnixHost_when_given() {
        let config: Config = "postgres://u@[::1]:6000/d?host=/tmp".parse().unwrap();

        assert_eq!(
            config.hosts,
            vec![Host::Tcp("::1".into()), Host::Unix("/tmp".into())]
        );
    }

    #[test]
    fn should_rejectMismatchedPorts_when_resolvingTargets() {
        let config = Config::new().host("a").host("b").host("c").port(1).port(2);

        assert!(config.targets().is_err());
    }
}
