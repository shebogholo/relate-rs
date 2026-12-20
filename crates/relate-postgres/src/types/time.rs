use bytes::{BufMut, BytesMut};
use relate_common::Error;
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use super::{Encoded, Format, FromSql, SqlValue, ToSql, Type, encode_mismatch, fixed};

const BINARY: Encoded = Encoded::Value(Format::Binary);
const NANOS_PER_MICRO: u32 = 1_000;
const MICROS_PER_DAY: i64 = 86_400_000_000;

fn epoch_date() -> Date {
    Date::from_calendar_date(2000, Month::January, 1).unwrap_or(Date::MIN)
}

fn epoch() -> PrimitiveDateTime {
    PrimitiveDateTime::new(epoch_date(), Time::MIDNIGHT)
}

fn decode_timestamp(
    value: &SqlValue<'_>,
    accepted: &[Type],
    rust_type: &str,
) -> Result<PrimitiveDateTime, Error> {
    let micros = i64::from_be_bytes(fixed(value, value.binary(accepted, rust_type)?)?);
    if micros == i64::MAX || micros == i64::MIN {
        return Err(value.invalid("infinite timestamps have no time-crate representation"));
    }
    epoch()
        .checked_add(Duration::microseconds(micros))
        .ok_or_else(|| value.invalid("timestamp is outside the time-crate range"))
}

fn exact_micros(timestamp: PrimitiveDateTime, rust_type: &str) -> Result<i64, Error> {
    if !timestamp.nanosecond().is_multiple_of(NANOS_PER_MICRO) {
        return Err(Error::encode(format!(
            "{rust_type} has sub-microsecond precision, which PostgreSQL would lose; round it to microseconds first"
        )));
    }
    i64::try_from((timestamp - epoch()).whole_microseconds())
        .map_err(|_| Error::encode(format!("{rust_type} is outside the PostgreSQL range")))
}

impl<'a> FromSql<'a> for PrimitiveDateTime {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        decode_timestamp(&value, &[Type::TIMESTAMP], "PrimitiveDateTime")
    }
}

impl ToSql for PrimitiveDateTime {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIMESTAMP {
            return Err(encode_mismatch("PrimitiveDateTime", ty));
        }
        out.put_i64(exact_micros(*self, "PrimitiveDateTime")?);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for OffsetDateTime {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        decode_timestamp(&value, &[Type::TIMESTAMPTZ], "OffsetDateTime")
            .map(PrimitiveDateTime::assume_utc)
    }
}

impl ToSql for OffsetDateTime {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIMESTAMPTZ {
            return Err(encode_mismatch("OffsetDateTime", ty));
        }
        let utc = self.to_offset(UtcOffset::UTC);
        out.put_i64(exact_micros(
            PrimitiveDateTime::new(utc.date(), utc.time()),
            "OffsetDateTime",
        )?);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for Date {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let days = i32::from_be_bytes(fixed(&value, value.binary(&[Type::DATE], "Date")?)?);
        epoch_date()
            .checked_add(Duration::days(i64::from(days)))
            .ok_or_else(|| value.invalid("date is outside the time-crate range"))
    }
}

impl ToSql for Date {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::DATE {
            return Err(encode_mismatch("Date", ty));
        }
        let days = i32::try_from((*self - epoch_date()).whole_days())
            .map_err(|_| Error::encode("date is outside the PostgreSQL range"))?;
        out.put_i32(days);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for Time {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let micros = i64::from_be_bytes(fixed(&value, value.binary(&[Type::TIME], "Time")?)?);
        if !(0..MICROS_PER_DAY).contains(&micros) {
            return Err(value.invalid("time is outside 00:00..24:00"));
        }
        Ok(Time::MIDNIGHT + Duration::microseconds(micros))
    }
}

impl ToSql for Time {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIME {
            return Err(encode_mismatch("Time", ty));
        }
        if !self.nanosecond().is_multiple_of(NANOS_PER_MICRO) {
            return Err(Error::encode(
                "Time has sub-microsecond precision, which PostgreSQL would lose",
            ));
        }
        let micros = i64::try_from((*self - Time::MIDNIGHT).whole_microseconds())
            .map_err(|_| Error::encode("time is out of range"))?;
        out.put_i64(micros);
        Ok(BINARY)
    }
}
