use relate_common::ErrorKind;

pub const QUERY_CANCELED: &str = "57014";
pub const INVALID_SQL_STATEMENT_NAME: &str = "26000";
pub const FEATURE_NOT_SUPPORTED: &str = "0A000";
pub const CACHED_PLAN_CHANGED_MESSAGE: &str = "cached plan must not change result type";

pub fn kind_for(code: &str) -> ErrorKind {
    match code {
        "23505" => ErrorKind::UniqueViolation,
        "23503" => ErrorKind::ForeignKeyViolation,
        "23514" => ErrorKind::CheckViolation,
        "23502" => ErrorKind::NotNullViolation,
        "40001" => ErrorKind::SerializationFailure,
        "40P01" => ErrorKind::Deadlock,
        "55P03" => ErrorKind::LockTimeout,
        "42601" | "42000" | "42602" | "42622" | "42P10" => ErrorKind::Syntax,
        "42501" => ErrorKind::InsufficientPrivilege,
        QUERY_CANCELED => ErrorKind::QueryCanceled,
        "28000" | "28P01" => ErrorKind::Authentication,
        "08000" | "08003" | "08006" | "57P01" | "57P02" | "57P03" => ErrorKind::ConnectionLost,
        _ => kind_for_class(code),
    }
}

fn kind_for_class(code: &str) -> ErrorKind {
    match code.get(..2) {
        Some("22") => ErrorKind::DataError,
        Some("42") if is_undefined_object(code) => ErrorKind::UndefinedObject,
        Some("08") => ErrorKind::Connect,
        Some("28") => ErrorKind::Authentication,
        _ => ErrorKind::Other,
    }
}

fn is_undefined_object(code: &str) -> bool {
    matches!(
        code,
        "42P01" | "42703" | "42883" | "42704" | "42P02" | "3F000" | "42P03"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_mapByCode_when_codeIsKnown() {
        assert_eq!(kind_for("23505"), ErrorKind::UniqueViolation);
        assert_eq!(kind_for("40P01"), ErrorKind::Deadlock);
        assert_eq!(kind_for("42P01"), ErrorKind::UndefinedObject);
    }

    #[test]
    fn should_mapByClass_when_codeIsNotListed() {
        assert_eq!(kind_for("22012"), ErrorKind::DataError);
        assert_eq!(kind_for("42P07"), ErrorKind::Other);
        assert_eq!(kind_for("XX000"), ErrorKind::Other);
        assert_eq!(kind_for(""), ErrorKind::Other);
    }
}
