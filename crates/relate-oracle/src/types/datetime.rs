use std::fmt;

use relate_common::{Error, Interval};

const CENTURY_OFFSET: i32 = 100;
const YEAR_OFFSET: i32 = 100;
const TIME_OFFSET: u8 = 1;
const DATE_LEN: usize = 7;
const TIMESTAMP_LEN: usize = 11;
const TIMESTAMP_TZ_LEN: usize = 13;
const TZ_HOUR_OFFSET: i16 = 20;
const TZ_MINUTE_OFFSET: i16 = 60;
const TZ_REGION_FLAG: u8 = 0x80;
const DURATION_MID: u32 = 0x8000_0000;
const DURATION_OFFSET: u8 = 60;
const INTERVAL_DS_LEN: usize = 11;
const INTERVAL_YM_LEN: usize = 5;
const NANOS_PER_SECOND: i64 = 1_000_000_000;
const SECONDS_PER_MINUTE: i64 = 60;
const MINUTES_PER_HOUR: i64 = 60;
const MONTHS_PER_YEAR: i32 = 12;
const MAX_NANOSECOND: u32 = 999_999_999;
const MIN_YEAR: i32 = -4712;
const MAX_YEAR: i32 = 9999;
const OFFSET_MINUTES: std::ops::RangeInclusive<i16> = -12 * 60..=14 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeZone {
    Offset(i16),
    Region(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Timestamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanosecond: u32,
    pub time_zone: Option<TimeZone>,
}

impl Timestamp {
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        nanosecond: u32,
    ) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            nanosecond,
            time_zone: None,
        }
    }

    pub fn with_offset_minutes(mut self, minutes: i16) -> Self {
        self.time_zone = Some(TimeZone::Offset(minutes));
        self
    }

    pub fn offset_minutes(&self) -> Option<i16> {
        match self.time_zone {
            Some(TimeZone::Offset(minutes)) => Some(minutes),
            _ => None,
        }
    }

    pub fn to_iso_string(&self) -> String {
        let mut text = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        );
        if self.nanosecond > 0 {
            text.push_str(format!(".{:09}", self.nanosecond).trim_end_matches('0'));
        }
        match self.time_zone {
            Some(TimeZone::Offset(minutes)) => {
                let sign = if minutes < 0 { '-' } else { '+' };
                text.push_str(&format!(
                    "{sign}{:02}:{:02}",
                    minutes.unsigned_abs() / 60,
                    minutes.unsigned_abs() % 60
                ));
            }
            Some(TimeZone::Region(_)) => text.push('Z'),
            None => {}
        }
        text
    }

    pub fn to_utc(&self) -> Result<Timestamp, Error> {
        match self.offset_minutes() {
            Some(minutes) => Ok(shift_minutes(self, -i64::from(minutes))?.with_offset_minutes(0)),
            None => Ok(*self),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        let is_valid = (MIN_YEAR..=MAX_YEAR).contains(&self.year)
            && (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
            && self.nanosecond <= MAX_NANOSECOND
            && self
                .offset_minutes()
                .is_none_or(|minutes| OFFSET_MINUTES.contains(&minutes));
        if is_valid {
            Ok(())
        } else {
            Err(Error::encode(format!(
                "timestamp {self} is outside the range Oracle accepts"
            )))
        }
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09}",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.nanosecond
        )?;
        match self.time_zone {
            Some(TimeZone::Offset(minutes)) => {
                let sign = if minutes < 0 { '-' } else { '+' };
                write!(
                    f,
                    " {sign}{:02}:{:02}",
                    minutes.unsigned_abs() / 60,
                    minutes.unsigned_abs() % 60
                )
            }
            Some(TimeZone::Region(id)) => write!(f, " UTC (region {id})"),
            None => Ok(()),
        }
    }
}

pub fn decode_timestamp(raw: &[u8]) -> Result<Timestamp, Error> {
    let byte = |index: usize| raw.get(index).copied().unwrap_or_default();
    if raw.len() < DATE_LEN {
        return Err(Error::decode(format!(
            "date value has {} bytes, expected at least {DATE_LEN}",
            raw.len()
        )));
    }
    let year = (i32::from(byte(0)) - CENTURY_OFFSET) * 100 + i32::from(byte(1)) - YEAR_OFFSET;
    let time = |index: usize| {
        byte(index)
            .checked_sub(TIME_OFFSET)
            .ok_or_else(|| Error::decode("date value has an invalid time field"))
    };
    let nanosecond = if raw.len() >= TIMESTAMP_LEN {
        be_u32(raw, DATE_LEN)
    } else {
        0
    };
    let timestamp = Timestamp {
        year,
        month: byte(2),
        day: byte(3),
        hour: time(4)?,
        minute: time(5)?,
        second: time(6)?,
        nanosecond,
        time_zone: decode_time_zone(raw),
    };
    if nanosecond > MAX_NANOSECOND || timestamp.month == 0 || timestamp.month > 12 {
        return Err(Error::decode(format!(
            "server sent an invalid date value {timestamp}"
        )));
    }
    match timestamp.offset_minutes() {
        Some(minutes) if minutes != 0 => shift_minutes(&timestamp, i64::from(minutes)),
        _ => Ok(timestamp),
    }
}

fn decode_time_zone(raw: &[u8]) -> Option<TimeZone> {
    if raw.len() < TIMESTAMP_TZ_LEN {
        return None;
    }
    let hour_byte = raw.get(TIMESTAMP_LEN).copied().unwrap_or_default();
    let minute_byte = raw.get(TIMESTAMP_LEN + 1).copied().unwrap_or_default();
    if hour_byte & TZ_REGION_FLAG != 0 {
        let region = (u16::from(hour_byte & !TZ_REGION_FLAG) << 6) | u16::from(minute_byte >> 2);
        return Some(TimeZone::Region(region));
    }
    let hours = i16::from(hour_byte) - TZ_HOUR_OFFSET;
    let minutes = i16::from(minute_byte) - TZ_MINUTE_OFFSET;
    Some(TimeZone::Offset(hours * 60 + minutes))
}

const MINUTES_PER_DAY: i64 = 24 * 60;
const DAYS_PER_ERA: i64 = 146_097;
const YEARS_PER_ERA: i64 = 400;

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 31,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(YEARS_PER_ERA);
    let year_of_era = year - era * YEARS_PER_ERA;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * DAYS_PER_ERA + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(DAYS_PER_ERA);
    let day_of_era = days - era * DAYS_PER_ERA;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * YEARS_PER_ERA + i64::from(month <= 2);
    (year, month, day)
}

fn shift_minutes(value: &Timestamp, minutes: i64) -> Result<Timestamp, Error> {
    let day = days_from_civil(
        i64::from(value.year),
        i64::from(value.month),
        i64::from(value.day),
    );
    let minute_of_day = i64::from(value.hour) * 60 + i64::from(value.minute) + minutes;
    let day = day + minute_of_day.div_euclid(MINUTES_PER_DAY);
    let minute_of_day = minute_of_day.rem_euclid(MINUTES_PER_DAY);
    let (year, month, day) = civil_from_days(day);
    let year = i32::try_from(year).map_err(|_| Error::decode("timestamp year is out of range"))?;
    Ok(Timestamp {
        year,
        month: month as u8,
        day: day as u8,
        hour: (minute_of_day / 60) as u8,
        minute: (minute_of_day % 60) as u8,
        second: value.second,
        nanosecond: value.nanosecond,
        time_zone: value.time_zone,
    })
}

fn be_u32(raw: &[u8], offset: usize) -> u32 {
    let byte = |index: usize| u32::from(raw.get(offset + index).copied().unwrap_or_default());
    (byte(0) << 24) | (byte(1) << 16) | (byte(2) << 8) | byte(3)
}

pub fn encode_date(value: &Timestamp) -> Result<Vec<u8>, Error> {
    value.validate()?;
    Ok(date_bytes(value).to_vec())
}

fn date_bytes(value: &Timestamp) -> [u8; DATE_LEN] {
    let century = value.year.div_euclid(100) + CENTURY_OFFSET;
    let year = value.year.rem_euclid(100) + YEAR_OFFSET;
    [
        century as u8,
        year as u8,
        value.month,
        value.day,
        value.hour + TIME_OFFSET,
        value.minute + TIME_OFFSET,
        value.second + TIME_OFFSET,
    ]
}

pub fn encode_timestamp(value: &Timestamp) -> Result<Vec<u8>, Error> {
    value.validate()?;
    let wire = match value.offset_minutes() {
        Some(minutes) if minutes != 0 => shift_minutes(value, -i64::from(minutes))?,
        _ => *value,
    };
    let mut out = date_bytes(&wire).to_vec();
    out.extend_from_slice(&wire.nanosecond.to_be_bytes());
    if let Some(minutes) = value.offset_minutes() {
        out.push((minutes / 60 + TZ_HOUR_OFFSET) as u8);
        out.push((minutes % 60 + TZ_MINUTE_OFFSET) as u8);
    }
    Ok(out)
}

pub fn decode_interval_ds(raw: &[u8]) -> Result<Interval, Error> {
    if raw.len() < INTERVAL_DS_LEN {
        return Err(Error::decode("INTERVAL DAY TO SECOND value is truncated"));
    }
    let days = be_u32(raw, 0).wrapping_sub(DURATION_MID) as i32;
    let field = |index: usize| {
        i64::from(raw.get(index).copied().unwrap_or_default()) - i64::from(DURATION_OFFSET)
    };
    let fraction = i64::from(be_u32(raw, 7).wrapping_sub(DURATION_MID) as i32);
    let seconds = (field(4) * MINUTES_PER_HOUR + field(5)) * SECONDS_PER_MINUTE + field(6);
    Ok(Interval::new(
        0,
        days,
        seconds * NANOS_PER_SECOND + fraction,
    ))
}

pub fn encode_interval_ds(value: &Interval) -> Result<Vec<u8>, Error> {
    if value.months != 0 {
        return Err(Error::encode(
            "an INTERVAL DAY TO SECOND cannot hold months",
        ));
    }
    let total_seconds = value.nanoseconds / NANOS_PER_SECOND;
    let fraction = value.nanoseconds % NANOS_PER_SECOND;
    let hours = total_seconds / (SECONDS_PER_MINUTE * MINUTES_PER_HOUR);
    let extra_days = hours / 24;
    let days = i64::from(value.days) + extra_days;
    let days = i32::try_from(days).map_err(|_| Error::encode("interval days out of range"))?;
    let hours = hours % 24;
    let minutes = (total_seconds / SECONDS_PER_MINUTE) % MINUTES_PER_HOUR;
    let seconds = total_seconds % SECONDS_PER_MINUTE;
    let offset = |part: i64| (part + i64::from(DURATION_OFFSET)) as u8;
    let mut out = Vec::with_capacity(INTERVAL_DS_LEN);
    out.extend_from_slice(&(days as u32).wrapping_add(DURATION_MID).to_be_bytes());
    out.push(offset(hours));
    out.push(offset(minutes));
    out.push(offset(seconds));
    out.extend_from_slice(
        &(fraction as i32 as u32)
            .wrapping_add(DURATION_MID)
            .to_be_bytes(),
    );
    Ok(out)
}

pub fn decode_interval_ym(raw: &[u8]) -> Result<Interval, Error> {
    if raw.len() < INTERVAL_YM_LEN {
        return Err(Error::decode("INTERVAL YEAR TO MONTH value is truncated"));
    }
    let years = be_u32(raw, 0).wrapping_sub(DURATION_MID) as i32;
    let months = i32::from(raw.get(4).copied().unwrap_or_default()) - i32::from(DURATION_OFFSET);
    let total = years
        .checked_mul(MONTHS_PER_YEAR)
        .and_then(|value| value.checked_add(months))
        .ok_or_else(|| Error::decode("INTERVAL YEAR TO MONTH value out of range"))?;
    Ok(Interval::new(total, 0, 0))
}

pub fn encode_interval_ym(value: &Interval) -> Result<Vec<u8>, Error> {
    if value.days != 0 || value.nanoseconds != 0 {
        return Err(Error::encode(
            "an INTERVAL YEAR TO MONTH can hold only years and months",
        ));
    }
    let years = value.months / MONTHS_PER_YEAR;
    let months = value.months % MONTHS_PER_YEAR;
    let mut out = (years as u32)
        .wrapping_add(DURATION_MID)
        .to_be_bytes()
        .to_vec();
    out.push((months + i32::from(DURATION_OFFSET)) as u8);
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn should_shiftAcrossYearBoundary_when_convertingToUtc() {
        let local = Timestamp::new(2024, 1, 1, 0, 15, 30, 7).with_offset_minutes(330);

        let utc = local.to_utc().unwrap();

        assert_eq!(
            utc,
            Timestamp::new(2023, 12, 31, 18, 45, 30, 7).with_offset_minutes(0)
        );
    }

    #[test]
    fn should_keepLocalFields_when_roundTrippingThroughWire() {
        for minutes in [-720, -330, 0, 345, 840] {
            let local =
                Timestamp::new(2024, 2, 29, 23, 59, 59, 999_999_999).with_offset_minutes(minutes);

            let decoded = decode_timestamp(&encode_timestamp(&local).unwrap()).unwrap();

            assert_eq!(decoded, local, "{minutes}");
        }
    }

    #[test]
    fn should_writeUtcFields_when_offsetIsNonZero() {
        let local = Timestamp::new(2024, 3, 1, 1, 0, 0, 0).with_offset_minutes(840);

        let wire = encode_timestamp(&local).unwrap();

        assert_eq!(&wire[2..5], &[2, 29, 12]);
    }

    #[test]
    fn should_refuseDate_when_dayExceedsMonthLength() {
        assert!(encode_timestamp(&Timestamp::new(2023, 2, 29, 0, 0, 0, 0)).is_err());
        assert!(encode_timestamp(&Timestamp::new(2024, 4, 31, 0, 0, 0, 0)).is_err());
        assert!(encode_timestamp(&Timestamp::new(2024, 2, 29, 0, 0, 0, 0)).is_ok());
    }

    #[test]
    fn should_printLocalTimeAndOffset_when_displayed() {
        let local = Timestamp::new(2024, 5, 6, 7, 8, 9, 0).with_offset_minutes(-330);

        assert_eq!(local.to_string(), "2024-05-06 07:08:09.000000000 -05:30");
    }

    use super::*;

    #[test]
    fn should_roundTripTimestamp_when_nanosecondsPresent() {
        let value = Timestamp::new(2026, 12, 20, 13, 45, 7, 123_456_789);

        let encoded = encode_timestamp(&value).unwrap();

        assert_eq!(encoded.len(), TIMESTAMP_LEN);
        assert_eq!(decode_timestamp(&encoded).unwrap(), value);
    }

    #[test]
    fn should_decodeKnownDate_when_sevenBytes() {
        let raw = [120, 126, 12, 20, 14, 46, 8];

        let value = decode_timestamp(&raw).unwrap();

        assert_eq!(value, Timestamp::new(2026, 12, 20, 13, 45, 7, 0));
    }

    #[test]
    fn should_decodeOffset_when_timeZonePresent() {
        let value = Timestamp::new(2026, 1, 2, 3, 4, 5, 6).with_offset_minutes(-330);

        let decoded = decode_timestamp(&encode_timestamp(&value).unwrap()).unwrap();

        assert_eq!(decoded.offset_minutes(), Some(-330));
    }

    #[test]
    fn should_reportRegion_when_namedTimeZone() {
        let mut raw = encode_timestamp(&Timestamp::new(2026, 1, 2, 3, 4, 5, 0)).unwrap();
        raw.extend_from_slice(&[0x80 | 0x01, 0x04]);

        let decoded = decode_timestamp(&raw).unwrap();

        assert_eq!(decoded.time_zone, Some(TimeZone::Region(65)));
    }

    #[test]
    fn should_roundTripIntervals_when_encodedAndDecoded() {
        let ds = Interval::new(0, -3, -(4 * 3600 + 5 * 60 + 6) * NANOS_PER_SECOND - 789);
        let ym = Interval::new(-27, 0, 0);

        assert_eq!(
            decode_interval_ds(&encode_interval_ds(&ds).unwrap()).unwrap(),
            ds
        );
        assert_eq!(
            decode_interval_ym(&encode_interval_ym(&ym).unwrap()).unwrap(),
            ym
        );
    }

    #[test]
    fn should_rejectInvalidTimestamp_when_encoding() {
        assert!(encode_timestamp(&Timestamp::new(2026, 13, 1, 0, 0, 0, 0)).is_err());
        assert!(encode_timestamp(&Timestamp::new(2026, 1, 1, 0, 0, 0, 1_000_000_000)).is_err());
    }

    #[test]
    fn should_acceptOffsets_when_atOracleBounds() {
        for minutes in [-720i16, -1, 0, 345, 840] {
            let value = Timestamp::new(2026, 1, 1, 0, 0, 0, 0).with_offset_minutes(minutes);

            let decoded = decode_timestamp(&encode_timestamp(&value).unwrap()).unwrap();

            assert_eq!(decoded.offset_minutes(), Some(minutes));
        }
    }

    #[test]
    fn should_rejectOffsets_when_outsideOracleRange() {
        for minutes in [-721i16, 841, i16::MIN, i16::MAX, 3000] {
            let value = Timestamp::new(2026, 1, 1, 0, 0, 0, 0).with_offset_minutes(minutes);

            assert!(encode_timestamp(&value).is_err(), "{minutes}");
        }
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryBytes(data: Vec<u8>) {
            let _ = decode_timestamp(&data);
            let _ = decode_interval_ds(&data);
            let _ = decode_interval_ym(&data);
        }
    }
}
