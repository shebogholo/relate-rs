use bytes::{BufMut, BytesMut};
use relate_common::wire::Reader;
use relate_common::{Decimal, Error};

use super::SqlValue;

const SIGN_POSITIVE: u16 = 0x0000;
const SIGN_NEGATIVE: u16 = 0x4000;
const SIGN_NAN: u16 = 0xC000;
const SIGN_POSITIVE_INFINITY: u16 = 0xD000;
const SIGN_NEGATIVE_INFINITY: u16 = 0xF000;
const DIGITS_PER_GROUP: i64 = 4;
const GROUP_BASE: u16 = 10_000;
const HEADER_LEN: usize = 8;

pub(crate) fn decode_numeric(value: &SqlValue<'_>, raw: &[u8]) -> Result<Decimal, Error> {
    let mut reader = Reader::new(raw);
    let group_count = reader.u16_be()?;
    let weight = i64::from(reader.i16_be()?);
    let sign = reader.u16_be()?;
    let display_scale = reader.u16_be()?;
    let is_negative = match sign {
        SIGN_POSITIVE => false,
        SIGN_NEGATIVE => true,
        SIGN_NAN => return Err(value.invalid("NaN cannot be represented as an exact decimal")),
        SIGN_POSITIVE_INFINITY | SIGN_NEGATIVE_INFINITY => {
            return Err(value.invalid("infinity cannot be represented as an exact decimal"));
        }
        other => return Err(value.invalid(&format!("unknown numeric sign {other:#06x}"))),
    };
    if reader.remaining() != usize::from(group_count) * 2 {
        return Err(value.invalid("numeric digit count does not match its length"));
    }
    let mut digits = Vec::with_capacity(usize::from(group_count) * 4);
    for _ in 0..group_count {
        let group = reader.u16_be()?;
        if group >= GROUP_BASE {
            return Err(value.invalid(&format!("numeric digit group {group} is out of range")));
        }
        digits.extend_from_slice(&[
            (group / 1000) as u8,
            (group / 100 % 10) as u8,
            (group / 10 % 10) as u8,
            (group % 10) as u8,
        ]);
    }
    let exponent = (weight - i64::from(group_count) + 1) * DIGITS_PER_GROUP;
    let exponent =
        i32::try_from(exponent).map_err(|_| value.invalid("numeric exponent is out of range"))?;
    Decimal::from_parts(is_negative, digits, exponent)
        .and_then(|decimal| decimal.with_scale(u32::from(display_scale)))
        .map_err(|error| value.invalid(error.message()))
}

pub(crate) fn encode_numeric(decimal: &Decimal, out: &mut BytesMut) -> Result<(), Error> {
    if decimal.is_zero() {
        out.put_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        return Ok(());
    }
    let digits = decimal.digits();
    let exponent = i64::from(decimal.exponent());
    let highest_power = exponent + digits.len() as i64 - 1;
    let weight = highest_power.div_euclid(DIGITS_PER_GROUP);
    let lowest_group = exponent.div_euclid(DIGITS_PER_GROUP);
    let group_count = usize::try_from(weight - lowest_group + 1)
        .map_err(|_| Error::encode("decimal has an invalid digit layout"))?;
    let mut groups = vec![0u16; group_count];
    for (index, digit) in digits.iter().enumerate() {
        let power = highest_power - index as i64;
        let slot = usize::try_from(weight - power.div_euclid(DIGITS_PER_GROUP))
            .map_err(|_| Error::encode("decimal has an invalid digit layout"))?;
        let place = power.rem_euclid(DIGITS_PER_GROUP) as u32;
        if let Some(group) = groups.get_mut(slot) {
            *group += u16::from(*digit) * 10u16.pow(place);
        }
    }
    let weight = i16::try_from(weight).map_err(|_| {
        Error::encode(format!(
            "decimal {decimal} is outside the range of PostgreSQL numeric"
        ))
    })?;
    let count = u16::try_from(group_count)
        .ok()
        .filter(|count| *count <= i16::MAX as u16)
        .ok_or_else(|| {
            Error::encode(format!(
                "decimal {decimal} has too many digits for PostgreSQL numeric"
            ))
        })?;
    let scale = u16::try_from(decimal.scale()).map_err(|_| {
        Error::encode(format!(
            "decimal {decimal} has too large a scale for PostgreSQL numeric"
        ))
    })?;
    out.reserve(HEADER_LEN + group_count * 2);
    out.put_u16(count);
    out.put_i16(weight);
    out.put_u16(if decimal.is_negative() {
        SIGN_NEGATIVE
    } else {
        SIGN_POSITIVE
    });
    out.put_u16(scale);
    for group in groups {
        out.put_u16(group);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Format, Type};

    fn round_trip(text: &str) -> Decimal {
        let decimal: Decimal = text.parse().unwrap();
        let mut out = BytesMut::new();
        encode_numeric(&decimal, &mut out).unwrap();
        let value = SqlValue::new(Type::NUMERIC, Format::Binary, Some(&out), "n");
        decode_numeric(&value, &out).unwrap()
    }

    #[test]
    fn should_matchServerLayout_when_encoding() {
        let decimal: Decimal = "12345.678".parse().unwrap();
        let mut out = BytesMut::new();

        encode_numeric(&decimal, &mut out).unwrap();

        assert_eq!(
            &out[..],
            &[0, 3, 0, 1, 0, 0, 0, 3, 0, 1, 0x09, 0x29, 0x1a, 0x7c]
        );
    }

    #[test]
    fn should_roundTrip_when_valuesAreEdgeCases() {
        for text in [
            "0",
            "1",
            "-1",
            "10000",
            "0.0001",
            "0.00001",
            "123456789012345678901234567890.123456789",
            "-9999.9999",
            "1e100",
            "1e-100",
        ] {
            assert_eq!(round_trip(text), text.parse::<Decimal>().unwrap(), "{text}");
        }
    }

    #[test]
    fn should_rejectNaN_when_decodingIntoDecimal() {
        let raw = [0, 0, 0, 0, 0xC0, 0, 0, 0];
        let value = SqlValue::new(Type::NUMERIC, Format::Binary, Some(&raw), "n");

        assert!(decode_numeric(&value, &raw).is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_roundTripAnyDecimal_when_encodedAndDecoded(integer: i64, fraction in 0u64..100_000_000, scale in 0usize..9) {
            let text = format!("{integer}.{}", &format!("{fraction:08}")[..scale.min(8)]);
            let text = text.trim_end_matches('.');
            proptest::prop_assert_eq!(round_trip(text), text.parse::<Decimal>().unwrap());
        }

        #[test]
        fn should_neverPanic_when_decodingArbitraryBytes(raw: Vec<u8>) {
            let value = SqlValue::new(Type::NUMERIC, Format::Binary, Some(&raw), "n");
            let _ = decode_numeric(&value, &raw);
        }
    }
}
