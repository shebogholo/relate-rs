use chrono::{
    DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone as _, Timelike,
    Utc,
};
use relate_common::Error;

use super::{
    BindValue, Column, EncodeContext, FromSql, OracleType, TimeZone, Timestamp, ToSql, require,
};

const SECONDS_PER_MINUTE: i32 = 60;

fn naive(column: &Column, value: &Timestamp) -> Result<NaiveDateTime, Error> {
    let date = NaiveDate::from_ymd_opt(value.year, u32::from(value.month), u32::from(value.day));
    let time = NaiveTime::from_hms_nano_opt(
        u32::from(value.hour),
        u32::from(value.minute),
        u32::from(value.second),
        value.nanosecond,
    );
    match (date, time) {
        (Some(date), Some(time)) => Ok(NaiveDateTime::new(date, time)),
        _ => Err(Error::decode(format!(
            "column {} holds a date chrono cannot represent: {value}",
            column.name
        ))),
    }
}

fn timestamp_from_naive(value: &NaiveDateTime) -> Timestamp {
    Timestamp::new(
        value.year(),
        value.month() as u8,
        value.day() as u8,
        value.hour() as u8,
        value.minute() as u8,
        value.second() as u8,
        value.nanosecond(),
    )
}

fn decode(column: &Column, raw: Option<&[u8]>) -> Result<Timestamp, Error> {
    Timestamp::from_sql(column, Some(require(column, raw)?))
}

fn mismatch(column: &Column, target: &str) -> Error {
    super::mismatch(column, target)
}

impl FromSql for NaiveDateTime {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match column.oracle_type {
            OracleType::Date | OracleType::Timestamp | OracleType::TimestampLtz => {
                naive(column, &decode(column, raw)?)
            }
            _ => Err(mismatch(column, "NaiveDateTime")),
        }
    }
}

impl FromSql for NaiveDate {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        let value = NaiveDateTime::from_sql(column, raw)?;
        if value.time() != NaiveTime::MIN {
            return Err(Error::decode(format!(
                "column {} holds {value}, which has a time of day; decode it as NaiveDateTime",
                column.name
            )));
        }
        Ok(value.date())
    }
}

impl FromSql for DateTime<Utc> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        match column.oracle_type {
            OracleType::TimestampTz => {
                let utc = decode(column, raw)?.to_utc()?;
                Ok(Utc.from_utc_datetime(&naive(column, &utc)?))
            }
            _ => Err(mismatch(column, "DateTime<Utc>")),
        }
    }
}

impl FromSql for DateTime<FixedOffset> {
    fn from_sql(column: &Column, raw: Option<&[u8]>) -> Result<Self, Error> {
        if column.oracle_type != OracleType::TimestampTz {
            return Err(mismatch(column, "DateTime<FixedOffset>"));
        }
        let value = decode(column, raw)?;
        let minutes = match value.time_zone {
            Some(TimeZone::Offset(minutes)) => minutes,
            _ => {
                return Err(Error::decode(format!(
                    "column {} uses a named time zone region; decode it as DateTime<Utc>",
                    column.name
                )));
            }
        };
        let offset =
            FixedOffset::east_opt(i32::from(minutes) * SECONDS_PER_MINUTE).ok_or_else(|| {
                Error::decode(format!(
                    "column {} has an invalid offset {minutes} minutes",
                    column.name
                ))
            })?;
        offset
            .from_local_datetime(&naive(column, &value)?)
            .single()
            .ok_or_else(|| {
                Error::decode(format!(
                    "column {} holds an ambiguous local time",
                    column.name
                ))
            })
    }
}

impl ToSql for NaiveDateTime {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        timestamp_from_naive(self).to_sql(context)
    }
}

impl ToSql for NaiveDate {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        super::Date(timestamp_from_naive(&self.and_time(NaiveTime::MIN))).to_sql(context)
    }
}

impl ToSql for DateTime<Utc> {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        timestamp_from_naive(&self.naive_utc())
            .with_offset_minutes(0)
            .to_sql(context)
    }
}

impl ToSql for DateTime<FixedOffset> {
    fn to_sql(&self, context: &EncodeContext) -> Result<BindValue, Error> {
        let seconds = self.offset().local_minus_utc();
        if seconds % SECONDS_PER_MINUTE != 0 {
            return Err(Error::encode(format!(
                "offset of {seconds} seconds is not a whole number of minutes, which Oracle cannot store"
            )));
        }
        let minutes = (seconds / SECONDS_PER_MINUTE) as i16;
        timestamp_from_naive(&self.naive_local())
            .with_offset_minutes(minutes)
            .to_sql(context)
    }
}
