use relate_common::Error;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use super::{
    BindValue, Column, EncodeContext, FromSql, OracleType, TimeZone, Timestamp, ToSql, require,
};

const SECONDS_PER_MINUTE: i32 = 60;

fn primitive(column: &Column, value: &Timestamp) -> Result<PrimitiveDateTime, Error> {
    let invalid = || {
        Error::decode(format!(
            "column {} holds a date the time crate cannot represent: {value}",
            column.name
        ))
    };
    let month = Month::try_from(value.month).map_err(|_| invalid())?;
    let date = Date::from_calendar_date(value.year, month, value.day).map_err(|_| invalid())?;
    let time = Time::from_hms_nano(value.hour, value.minute, value.second, value.nanosecond)
        .map_err(|_| invalid())?;
    Ok(PrimitiveDateTime::new(date, time))
}

fn timestamp_from_primitive(value: &PrimitiveDateTime) -> Timestamp {
    Timestamp::new(
        value.year(),
        u8::from(value.month()),
        value.day(),
        value.hour(),
        value.minute(),
        value.second(),
        value.nanosecond(),
    )
}

fn decode(column: &Column, raw: Option<&[u8]>) -> Result<Timestamp, Error> {
    Timestamp::from_sql(column, Some(require(column, raw)?))
}

impl FromSql for PrimitiveDateTime {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match column.oracle_type {
            OracleType::Date | OracleType::Timestamp | OracleType::TimestampLtz => {
                primitive(column, &decode(column, raw)?)
            }
            _ => Err(super::mismatch(column, "PrimitiveDateTime")),
        }
    }
}

impl FromSql for OffsetDateTime {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        if column.oracle_type != OracleType::TimestampTz {
            return Err(super::mismatch(column, "OffsetDateTime"));
        }
        let value = decode(column, raw)?;
        let local = primitive(column, &value)?;
        match value.time_zone {
            Some(TimeZone::Offset(minutes)) => {
                let offset = UtcOffset::from_whole_seconds(i32::from(minutes) * SECONDS_PER_MINUTE)
                    .map_err(|_| {
                        Error::decode(format!("column {} has an invalid offset", column.name))
                    })?;
                Ok(local.assume_offset(offset))
            }
            _ => Ok(local.assume_utc()),
        }
    }
}

impl ToSql for PrimitiveDateTime {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        timestamp_from_primitive(self).to_sql(context)
    }
}

impl ToSql for OffsetDateTime {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        let seconds = self.offset().whole_seconds();
        if seconds % SECONDS_PER_MINUTE != 0 {
            return Err(Error::encode(format!(
                "offset of {seconds} seconds is not a whole number of minutes, which Oracle cannot store"
            )));
        }
        let minutes = (seconds / SECONDS_PER_MINUTE) as i16;
        timestamp_from_primitive(&PrimitiveDateTime::new(self.date(), self.time()))
            .with_offset_minutes(minutes)
            .to_sql(context)
    }
}
