use bytes::{BufMut, BytesMut};
use chrono::{
    DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
};
use relate_common::Error;

use super::{Encoded, Format, FromSql, SqlValue, ToSql, Type, encode_mismatch, fixed};

const BINARY: Encoded = Encoded::Value(Format::Binary);
const INFINITY_MICROS: i64 = i64::MAX;
const NEGATIVE_INFINITY_MICROS: i64 = i64::MIN;
const INFINITY_DAYS: i32 = i32::MAX;
const NEGATIVE_INFINITY_DAYS: i32 = i32::MIN;
const NANOS_PER_MICRO: u32 = 1_000;

fn epoch_date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or_default()
}

fn epoch() -> NaiveDateTime {
    epoch_date().and_time(NaiveTime::MIN)
}

fn decode_timestamp(
    value: &SqlValue<'_>,
    accepted: &[Type],
    rust_type: &str,
) -> Result<NaiveDateTime, Error> {
    let micros = i64::from_be_bytes(fixed(value, value.binary(accepted, rust_type)?)?);
    if micros == INFINITY_MICROS || micros == NEGATIVE_INFINITY_MICROS {
        return Err(value.invalid("infinite timestamps have no chrono representation"));
    }
    epoch()
        .checked_add_signed(Duration::microseconds(micros))
        .ok_or_else(|| value.invalid("timestamp is outside the chrono range"))
}

fn exact_micros(timestamp: NaiveDateTime, rust_type: &str) -> Result<i64, Error> {
    if !timestamp.nanosecond().is_multiple_of(NANOS_PER_MICRO) {
        return Err(Error::encode(format!(
            "{rust_type} has sub-microsecond precision, which PostgreSQL would lose; round it to microseconds first"
        )));
    }
    (timestamp - epoch())
        .num_microseconds()
        .ok_or_else(|| Error::encode(format!("{rust_type} is outside the PostgreSQL range")))
}

impl<'a> FromSql<'a> for NaiveDateTime {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        decode_timestamp(&value, &[Type::TIMESTAMP], "NaiveDateTime")
    }
}

impl ToSql for NaiveDateTime {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIMESTAMP {
            return Err(encode_mismatch("NaiveDateTime", ty));
        }
        out.put_i64(exact_micros(*self, "NaiveDateTime")?);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for DateTime<Utc> {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        decode_timestamp(&value, &[Type::TIMESTAMPTZ], "DateTime<Utc>").map(|naive| naive.and_utc())
    }
}

impl<'a> FromSql<'a> for DateTime<FixedOffset> {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        DateTime::<Utc>::from_sql(value).map(|utc| utc.fixed_offset())
    }
}

impl<Tz: TimeZone> ToSql for DateTime<Tz>
where
    Tz::Offset: Sync,
{
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIMESTAMPTZ {
            return Err(encode_mismatch("DateTime", ty));
        }
        out.put_i64(exact_micros(self.naive_utc(), "DateTime")?);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for NaiveDate {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let days = i32::from_be_bytes(fixed(&value, value.binary(&[Type::DATE], "NaiveDate")?)?);
        if days == INFINITY_DAYS || days == NEGATIVE_INFINITY_DAYS {
            return Err(value.invalid("infinite dates have no chrono representation"));
        }
        epoch_date()
            .checked_add_signed(Duration::days(i64::from(days)))
            .ok_or_else(|| value.invalid("date is outside the chrono range"))
    }
}

impl ToSql for NaiveDate {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::DATE {
            return Err(encode_mismatch("NaiveDate", ty));
        }
        let days = i32::try_from((*self - epoch_date()).num_days())
            .map_err(|_| Error::encode("date is outside the PostgreSQL range"))?;
        out.put_i32(days);
        Ok(BINARY)
    }
}

impl<'a> FromSql<'a> for NaiveTime {
    fn from_sql(value: SqlValue<'a>) -> Result<Self, Error> {
        let micros = i64::from_be_bytes(fixed(&value, value.binary(&[Type::TIME], "NaiveTime")?)?);
        let seconds = u32::try_from(micros.div_euclid(1_000_000))
            .map_err(|_| value.invalid("time is out of range"))?;
        let nanos = u32::try_from(micros.rem_euclid(1_000_000) * 1_000)
            .map_err(|_| value.invalid("time is out of range"))?;
        NaiveTime::from_num_seconds_from_midnight_opt(seconds, nanos)
            .ok_or_else(|| value.invalid("time is outside 00:00..24:00"))
    }
}

impl ToSql for NaiveTime {
    fn to_sql(&self, ty: Type, out: &mut BytesMut) -> Result<Encoded, Error> {
        if ty != Type::TIME {
            return Err(encode_mismatch("NaiveTime", ty));
        }
        if !self.nanosecond().is_multiple_of(NANOS_PER_MICRO) {
            return Err(Error::encode(
                "NaiveTime has sub-microsecond precision, which PostgreSQL would lose",
            ));
        }
        let micros = i64::from(self.num_seconds_from_midnight()) * 1_000_000
            + i64::from(self.nanosecond() / NANOS_PER_MICRO);
        out.put_i64(micros);
        Ok(BINARY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T>(value: T, ty: Type) -> T
    where
        T: ToSql + for<'a> FromSql<'a>,
    {
        let mut out = BytesMut::new();
        value.to_sql(ty, &mut out).unwrap();
        T::from_sql(SqlValue::new(ty, Format::Binary, Some(&out), "c")).unwrap()
    }

    #[test]
    fn should_roundTrip_when_temporalValuesAreExact() {
        let timestamp = NaiveDate::from_ymd_opt(1969, 7, 20)
            .unwrap()
            .and_hms_micro_opt(20, 17, 40, 123_456)
            .unwrap();
        assert_eq!(round_trip(timestamp, Type::TIMESTAMP), timestamp);
        assert_eq!(
            round_trip(timestamp.and_utc(), Type::TIMESTAMPTZ),
            timestamp.and_utc()
        );
        assert_eq!(round_trip(timestamp.date(), Type::DATE), timestamp.date());
        assert_eq!(round_trip(timestamp.time(), Type::TIME), timestamp.time());
    }

    #[test]
    fn should_refuseEncode_when_nanosecondsWouldBeLost() {
        let timestamp = NaiveDate::from_ymd_opt(2024, 1, 1)
            .unwrap()
            .and_hms_nano_opt(0, 0, 0, 1)
            .unwrap();
        let mut out = BytesMut::new();

        assert!(timestamp.to_sql(Type::TIMESTAMP, &mut out).is_err());
    }

    #[test]
    fn should_refuseDecode_when_timestampIsInfinite() {
        let raw = i64::MAX.to_be_bytes();

        let decoded = NaiveDateTime::from_sql(SqlValue::new(
            Type::TIMESTAMP,
            Format::Binary,
            Some(&raw),
            "c",
        ));

        assert!(decoded.is_err());
    }
}
