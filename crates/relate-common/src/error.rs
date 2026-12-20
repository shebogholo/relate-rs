use std::error::Error as StdError;
use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    UniqueViolation,
    ForeignKeyViolation,
    CheckViolation,
    NotNullViolation,
    SerializationFailure,
    Deadlock,
    LockTimeout,
    Syntax,
    UndefinedObject,
    InsufficientPrivilege,
    DataError,
    QueryCanceled,
    Timeout,
    Authentication,
    Tls,
    Connect,
    ConnectionLost,
    Protocol,
    PoolTimedOut,
    PoolClosed,
    Decode,
    Encode,
    Config,
    Unsupported,
    Other,
}

impl ErrorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UniqueViolation => "unique_violation",
            Self::ForeignKeyViolation => "foreign_key_violation",
            Self::CheckViolation => "check_violation",
            Self::NotNullViolation => "not_null_violation",
            Self::SerializationFailure => "serialization_failure",
            Self::Deadlock => "deadlock",
            Self::LockTimeout => "lock_timeout",
            Self::Syntax => "syntax",
            Self::UndefinedObject => "undefined_object",
            Self::InsufficientPrivilege => "insufficient_privilege",
            Self::DataError => "data_error",
            Self::QueryCanceled => "query_canceled",
            Self::Timeout => "timeout",
            Self::Authentication => "authentication",
            Self::Tls => "tls",
            Self::Connect => "connect",
            Self::ConnectionLost => "connection_lost",
            Self::Protocol => "protocol",
            Self::PoolTimedOut => "pool_timed_out",
            Self::PoolClosed => "pool_closed",
            Self::Decode => "decode",
            Self::Encode => "encode",
            Self::Config => "config",
            Self::Unsupported => "unsupported",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabaseError {
    pub code: String,
    pub message: String,
    pub severity: Option<String>,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub position: Option<u32>,
    pub internal_position: Option<u32>,
    pub internal_query: Option<String>,
    pub context: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub column: Option<String>,
    pub data_type: Option<String>,
    pub constraint: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub routine: Option<String>,
    pub row_offset: Option<u64>,
}

impl DatabaseError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            ..Self::default()
        }
    }
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code.starts_with("ORA-") {
            write!(f, "{}: {}", self.code, self.message.trim_end())?;
        } else {
            let severity = self.severity.as_deref().unwrap_or("ERROR");
            write!(f, "{severity} {}: {}", self.code, self.message)?;
        }
        if let Some(detail) = &self.detail {
            write!(f, " (detail: {detail})")?;
        }
        if let Some(hint) = &self.hint {
            write!(f, " (hint: {hint})")?;
        }
        Ok(())
    }
}

type Source = Box<dyn StdError + Send + Sync + 'static>;

struct Inner {
    kind: ErrorKind,
    message: String,
    database: Option<DatabaseError>,
    source: Option<Source>,
    is_connection_usable: bool,
    may_have_reached_server: bool,
    is_outcome_unknown: bool,
}

pub struct Error(Box<Inner>);

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self(Box::new(Inner {
            kind,
            message: message.into(),
            database: None,
            source: None,
            is_connection_usable: false,
            may_have_reached_server: true,
            is_outcome_unknown: false,
        }))
    }

    pub fn database(kind: ErrorKind, error: DatabaseError) -> Self {
        let mut built = Self::new(kind, String::new());
        built.0.database = Some(error);
        built.0.is_connection_usable = true;
        built
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }

    pub fn decode(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Decode, message).with_connection_usable(true)
    }

    pub fn encode(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Encode, message).with_connection_usable(true)
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Config, message)
    }

    pub fn connection_lost(source: std::io::Error) -> Self {
        Self::new(
            ErrorKind::ConnectionLost,
            "connection to the database server was lost",
        )
        .with_source(source)
    }

    pub fn with_source(mut self, source: impl Into<Source>) -> Self {
        self.0.source = Some(source.into());
        self
    }

    pub fn with_connection_usable(mut self, is_usable: bool) -> Self {
        self.0.is_connection_usable = is_usable;
        self
    }

    pub fn with_reached_server(mut self, may_have_reached: bool) -> Self {
        self.0.may_have_reached_server = may_have_reached;
        self
    }

    pub fn with_outcome_unknown(mut self, is_unknown: bool) -> Self {
        self.0.is_outcome_unknown = is_unknown;
        self
    }

    pub fn with_context(mut self, context: impl fmt::Display) -> Self {
        self.0.message = if self.0.message.is_empty() {
            context.to_string()
        } else {
            format!("{context}: {}", self.0.message)
        };
        self
    }

    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn as_database(&self) -> Option<&DatabaseError> {
        self.0.database.as_ref()
    }

    pub fn code(&self) -> Option<&str> {
        self.0.database.as_ref().map(|db| db.code.as_str())
    }

    pub fn is_connection_usable(&self) -> bool {
        self.0.is_connection_usable
    }

    pub fn may_have_reached_server(&self) -> bool {
        self.0.may_have_reached_server
    }

    pub fn is_outcome_unknown(&self) -> bool {
        self.0.is_outcome_unknown
            || (matches!(self.0.kind, ErrorKind::ConnectionLost | ErrorKind::Protocol)
                && self.0.may_have_reached_server)
    }

    pub fn is_retryable(&self) -> bool {
        match self.0.kind {
            ErrorKind::SerializationFailure | ErrorKind::Deadlock => true,
            ErrorKind::ConnectionLost | ErrorKind::Connect | ErrorKind::PoolTimedOut => {
                !self.0.may_have_reached_server
            }
            _ => false,
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = f.debug_struct("Error");
        out.field("kind", &self.0.kind);
        if !self.0.message.is_empty() {
            out.field("message", &self.0.message);
        }
        if let Some(db) = &self.0.database {
            out.field("database", db);
        }
        if let Some(source) = &self.0.source {
            out.field("source", source);
        }
        out.field("is_connection_usable", &self.0.is_connection_usable)
            .finish()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.0.database, self.0.message.is_empty()) {
            (Some(db), true) => write!(f, "{db}"),
            (Some(db), false) => write!(f, "{}: {db}", self.0.message),
            (None, _) => {
                write!(f, "{}", self.0.message)?;
                if let Some(source) = &self.0.source {
                    write!(f, ": {source}")?;
                }
                Ok(())
            }
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0
            .source
            .as_ref()
            .map(|source| source.as_ref() as &(dyn StdError + 'static))
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::connection_lost(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_formatOracleCode_when_databaseErrorIsOracle() {
        let error = Error::database(
            ErrorKind::UniqueViolation,
            DatabaseError::new("ORA-00001", "unique constraint (APP.PK) violated\n"),
        );

        let text = error.to_string();

        assert_eq!(text, "ORA-00001: unique constraint (APP.PK) violated");
        assert!(error.is_connection_usable());
        assert_eq!(error.code(), Some("ORA-00001"));
    }

    #[test]
    fn should_beRetryable_when_connectionLostBeforeSend() {
        let error = Error::new(ErrorKind::ConnectionLost, "lost").with_reached_server(false);

        assert!(error.is_retryable());
    }

    #[test]
    fn should_reportUnknownOutcome_when_connectionLostAfterSend() {
        let lost = Error::new(ErrorKind::ConnectionLost, "lost");
        let before_send = Error::new(ErrorKind::ConnectionLost, "lost").with_reached_server(false);
        let timeout = Error::new(ErrorKind::Timeout, "slow").with_outcome_unknown(true);

        assert!(lost.is_outcome_unknown());
        assert!(!before_send.is_outcome_unknown());
        assert!(timeout.is_outcome_unknown());
        assert!(!Error::new(ErrorKind::Timeout, "slow").is_outcome_unknown());
        assert!(Error::protocol("garbled reply").is_outcome_unknown());
    }

    #[test]
    fn should_notBeRetryable_when_connectionLostAfterSend() {
        let error = Error::new(ErrorKind::ConnectionLost, "lost");

        assert!(!error.is_retryable());
    }

    #[test]
    fn should_includeDetail_when_postgresErrorHasDetail() {
        let mut db = DatabaseError::new("23505", "duplicate key value");
        db.detail = Some("Key (id)=(1) already exists.".into());
        let error = Error::database(ErrorKind::UniqueViolation, db);

        assert_eq!(
            error.to_string(),
            "ERROR 23505: duplicate key value (detail: Key (id)=(1) already exists.)"
        );
    }
}
