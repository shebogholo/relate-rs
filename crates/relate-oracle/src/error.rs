use relate_common::{DatabaseError, Error, ErrorKind};

use crate::proto::response::ErrorInfo;

const ORA_UNIQUE_VIOLATION: u32 = 1;
const ORA_DEADLOCK: u32 = 60;
const ORA_RESOURCE_BUSY: u32 = 54;
const ORA_LOCK_TIMEOUT: u32 = 30006;
const ORA_SERIALIZATION_FAILURE: u32 = 8177;
const ORA_NOT_NULL_VIOLATION: u32 = 1400;
const ORA_NOT_NULL_UPDATE: u32 = 1407;
const ORA_CHECK_VIOLATION: u32 = 2290;
const ORA_PARENT_KEY_NOT_FOUND: u32 = 2291;
const ORA_CHILD_RECORD_FOUND: u32 = 2292;
const ORA_USER_CANCEL: u32 = 1013;
const ORA_INVALID_LOGON: u32 = 1017;
const ORA_ACCOUNT_LOCKED: u32 = 28000;
const ORA_PASSWORD_EXPIRED: u32 = 28001;
const ORA_NO_PRIVILEGE: u32 = 1031;
const ORA_TABLE_NOT_FOUND: u32 = 942;
const ORA_INVALID_IDENTIFIER: u32 = 904;
const ORA_OBJECT_NOT_FOUND: u32 = 4043;
const ORA_SEQUENCE_NOT_FOUND: u32 = 2289;
const ORA_PROCEDURE_NOT_FOUND: u32 = 6550;
const ORA_CALL_TIMEOUT: u32 = 3156;
const SYNTAX_ERROR_RANGE: std::ops::RangeInclusive<u32> = 900..=999;
const DATA_ERROR_CODES: [u32; 9] = [1722, 1438, 1830, 1840, 1841, 1843, 1847, 1858, 12899];
const NUMERIC_VALUE_ERROR: u32 = 6502;
const DIVIDE_BY_ZERO: u32 = 1476;
const CONNECTION_LOST_CODES: [u32; 12] = [
    28, 31, 1012, 1033, 1034, 1089, 1092, 2396, 3113, 3114, 3135, 25408,
];
const ORA_TEXT_PREFIX_LEN: usize = "ORA-00000: ".len();

pub fn kind_for(number: u32) -> ErrorKind {
    match number {
        ORA_UNIQUE_VIOLATION => ErrorKind::UniqueViolation,
        ORA_PARENT_KEY_NOT_FOUND | ORA_CHILD_RECORD_FOUND => ErrorKind::ForeignKeyViolation,
        ORA_CHECK_VIOLATION => ErrorKind::CheckViolation,
        ORA_NOT_NULL_VIOLATION | ORA_NOT_NULL_UPDATE => ErrorKind::NotNullViolation,
        ORA_SERIALIZATION_FAILURE => ErrorKind::SerializationFailure,
        ORA_DEADLOCK => ErrorKind::Deadlock,
        ORA_RESOURCE_BUSY | ORA_LOCK_TIMEOUT => ErrorKind::LockTimeout,
        ORA_USER_CANCEL => ErrorKind::QueryCanceled,
        ORA_CALL_TIMEOUT => ErrorKind::Timeout,
        ORA_INVALID_LOGON | ORA_ACCOUNT_LOCKED | ORA_PASSWORD_EXPIRED => ErrorKind::Authentication,
        ORA_NO_PRIVILEGE => ErrorKind::InsufficientPrivilege,
        ORA_TABLE_NOT_FOUND
        | ORA_INVALID_IDENTIFIER
        | ORA_OBJECT_NOT_FOUND
        | ORA_SEQUENCE_NOT_FOUND
        | ORA_PROCEDURE_NOT_FOUND => ErrorKind::UndefinedObject,
        NUMERIC_VALUE_ERROR | DIVIDE_BY_ZERO => ErrorKind::DataError,
        code if DATA_ERROR_CODES.contains(&code) => ErrorKind::DataError,
        code if CONNECTION_LOST_CODES.contains(&code) => ErrorKind::ConnectionLost,
        code if SYNTAX_ERROR_RANGE.contains(&code) => ErrorKind::Syntax,
        _ => ErrorKind::Other,
    }
}

pub fn is_session_dead(number: u32) -> bool {
    CONNECTION_LOST_CODES.contains(&number)
}

pub fn is_integrity_error(number: u32) -> bool {
    matches!(
        kind_for(number),
        ErrorKind::UniqueViolation
            | ErrorKind::ForeignKeyViolation
            | ErrorKind::CheckViolation
            | ErrorKind::NotNullViolation
    )
}

pub fn database_error(info: &ErrorInfo) -> Error {
    let code = format!("ORA-{:05}", info.number);
    let raw_message = info.message.clone().unwrap_or_default();
    let message = if raw_message.starts_with(&code) {
        raw_message
            .get(ORA_TEXT_PREFIX_LEN..)
            .unwrap_or_default()
            .to_owned()
    } else {
        raw_message
    };
    let mut db = DatabaseError::new(code, message);
    if info.position > 0 {
        db.position = Some(u32::from(info.position));
    }
    if info.row_count > 0 {
        db.row_offset = Some(info.row_count);
    }
    Error::database(kind_for(info.number), db).with_connection_usable(!is_session_dead(info.number))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(number: u32, message: &str) -> ErrorInfo {
        ErrorInfo {
            number,
            message: Some(message.to_owned()),
            ..ErrorInfo::default()
        }
    }

    #[test]
    fn should_keepOracleCodeAndMessage_when_converting() {
        let error = database_error(&info(1, "ORA-00001: unique constraint (APP.PK) violated"));

        assert_eq!(error.kind(), ErrorKind::UniqueViolation);
        assert_eq!(error.code(), Some("ORA-00001"));
        assert_eq!(
            error.as_database().unwrap().message,
            "unique constraint (APP.PK) violated"
        );
        assert!(error.is_connection_usable());
        assert_eq!(
            error.to_string(),
            "ORA-00001: unique constraint (APP.PK) violated"
        );
    }

    #[test]
    fn should_treatSessionAsLost_when_idleTimeoutOrFailoverCodesArrive() {
        assert!(is_session_dead(2396));
        assert!(is_session_dead(25408));
        assert_eq!(kind_for(2396), ErrorKind::ConnectionLost);
    }

    #[test]
    fn should_markConnectionUnusable_when_sessionKilled() {
        let error = database_error(&info(28, "ORA-00028: your session has been killed"));

        assert!(!error.is_connection_usable());
        assert_eq!(error.kind(), ErrorKind::ConnectionLost);
    }

    #[test]
    fn should_mapCommonCodes_when_classifying() {
        assert_eq!(kind_for(2291), ErrorKind::ForeignKeyViolation);
        assert_eq!(kind_for(942), ErrorKind::UndefinedObject);
        assert_eq!(kind_for(923), ErrorKind::Syntax);
        assert_eq!(kind_for(60), ErrorKind::Deadlock);
        assert_eq!(kind_for(8177), ErrorKind::SerializationFailure);
        assert_eq!(kind_for(1013), ErrorKind::QueryCanceled);
        assert_eq!(kind_for(1722), ErrorKind::DataError);
    }
}
