use relate_common::{Decimal, Error};

const ZERO_BYTE: u8 = 0x80;
const POSITIVE_FLAG: u8 = 0x80;
const EXPONENT_BIAS: i32 = 193;
const NEGATIVE_TERMINATOR: u8 = 102;
const NEGATIVE_DIGIT_BASE: u8 = 101;
const MAX_PAIRS: usize = 20;
const MIN_EXPONENT: i32 = -65;
const MAX_EXPONENT: i32 = 62;
const MAX_ENCODED_LEN: usize = 21;
const BASE_100_MAX_DIGIT: u8 = 99;

pub fn decode_number(raw: &[u8]) -> Result<Decimal, Error> {
    let (&first, mantissa) = raw
        .split_first()
        .ok_or_else(|| Error::decode("NUMBER value is empty"))?;
    if raw.len() > MAX_ENCODED_LEN {
        return Err(Error::decode(format!(
            "NUMBER value has {} bytes, more than {MAX_ENCODED_LEN}",
            raw.len()
        )));
    }
    let is_positive = first & POSITIVE_FLAG != 0;
    if mantissa.is_empty() {
        return if is_positive {
            Ok(Decimal::zero())
        } else {
            Err(Error::decode(
                "NUMBER value is negative infinity, which has no exact decimal value",
            ))
        };
    }
    let exponent_byte = if is_positive { first } else { !first };
    let exponent = i32::from(exponent_byte) - EXPONENT_BIAS;
    let pairs = mantissa_pairs(mantissa, is_positive)?;
    let mut digits = Vec::with_capacity(pairs.len() * 2);
    for pair in &pairs {
        digits.push(pair / 10);
        digits.push(pair % 10);
    }
    let pair_count = pairs.len() as i32;
    Decimal::from_parts(!is_positive, digits, 2 * (exponent - pair_count + 1))
        .map_err(|error| Error::decode(format!("NUMBER value out of range: {error}")))
}

fn mantissa_pairs(mantissa: &[u8], is_positive: bool) -> Result<Vec<u8>, Error> {
    let trimmed = match mantissa.split_last() {
        Some((&NEGATIVE_TERMINATOR, rest)) if !is_positive => rest,
        _ => mantissa,
    };
    trimmed
        .iter()
        .map(|byte| {
            let pair = if is_positive {
                byte.checked_sub(1)
            } else {
                NEGATIVE_DIGIT_BASE.checked_sub(*byte)
            };
            pair.filter(|pair| *pair <= BASE_100_MAX_DIGIT)
                .ok_or_else(|| {
                    Error::decode(format!("NUMBER value has an invalid digit byte {byte}"))
                })
        })
        .collect()
}

pub fn encode_number(value: &Decimal) -> Result<Vec<u8>, Error> {
    if value.is_zero() {
        return Ok(vec![ZERO_BYTE]);
    }
    let mut digits = value.digits().to_vec();
    let mut exponent = i64::from(value.exponent());
    if exponent.rem_euclid(2) == 1 {
        digits.push(0);
        exponent -= 1;
    }
    if digits.len() % 2 == 1 {
        digits.insert(0, 0);
    }
    let pairs: Vec<u8> = digits
        .chunks(2)
        .map(|pair| pair.iter().fold(0, |acc, d| acc * 10 + d))
        .collect();
    if pairs.len() > MAX_PAIRS {
        return Err(Error::encode(format!(
            "decimal {value} has more than 40 significant digits and cannot be stored in an Oracle NUMBER without rounding"
        )));
    }
    let first_exponent = exponent / 2 + pairs.len() as i64 - 1;
    if !(i64::from(MIN_EXPONENT)..=i64::from(MAX_EXPONENT)).contains(&first_exponent) {
        return Err(Error::encode(format!(
            "decimal {value} is outside the range of an Oracle NUMBER"
        )));
    }
    Ok(assemble(value.is_negative(), first_exponent as i32, &pairs))
}

fn assemble(is_negative: bool, first_exponent: i32, pairs: &[u8]) -> Vec<u8> {
    let exponent_byte = (first_exponent + EXPONENT_BIAS) as u8;
    let mut out = Vec::with_capacity(pairs.len() + 2);
    if is_negative {
        out.push(!exponent_byte);
        out.extend(pairs.iter().map(|pair| NEGATIVE_DIGIT_BASE - pair));
        if pairs.len() < MAX_PAIRS {
            out.push(NEGATIVE_TERMINATOR);
        }
    } else {
        out.push(exponent_byte);
        out.extend(pairs.iter().map(|pair| pair + 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn should_matchKnownEncodings_when_encodingNumbers() {
        let cases: [(&str, &[u8]); 7] = [
            ("0", &[0x80]),
            ("1", &[0xc1, 2]),
            ("-1", &[0x3e, 100, 102]),
            ("100", &[0xc2, 2]),
            ("123.45", &[0xc2, 2, 24, 46]),
            ("0.01", &[0xc0, 2]),
            ("-123.45", &[0x3d, 100, 78, 56, 102]),
        ];
        for (text, bytes) in cases {
            assert_eq!(encode_number(&dec(text)).unwrap(), bytes, "{text}");
            assert_eq!(decode_number(bytes).unwrap(), dec(text), "{text}");
        }
    }

    #[test]
    fn should_rejectPrecisionLoss_when_tooManyDigits() {
        let value = dec("1234567890123456789012345678901234567890123");

        assert!(encode_number(&value).is_err());
    }

    #[test]
    fn should_rejectOutOfRange_when_exponentTooLarge() {
        assert!(encode_number(&dec("1e126")).is_err());
        assert!(encode_number(&dec("1e-131")).is_err());
        assert!(encode_number(&dec("9.99e125")).is_ok());
    }

    #[test]
    fn should_returnError_when_digitByteInvalid() {
        assert!(decode_number(&[0xc1, 0]).is_err());
        assert!(decode_number(&[0xc1, 150]).is_err());
        assert!(decode_number(&[]).is_err());
    }

    #[test]
    fn should_rejectNegativeInfinity_when_decoding() {
        assert!(decode_number(&[0x00]).is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_roundTripIntegers_when_withinNumberRange(value: i64) {
            let decimal = Decimal::from(value);
            let encoded = encode_number(&decimal).unwrap();
            proptest::prop_assert_eq!(decode_number(&encoded).unwrap(), decimal);
        }

        #[test]
        fn should_roundTripDecimals_when_scaleVaries(mantissa: i64, scale in 0u32..30) {
            let text = format!("{mantissa}e-{scale}");
            let decimal = dec(&text);
            let encoded = encode_number(&decimal).unwrap();
            proptest::prop_assert_eq!(decode_number(&encoded).unwrap(), decimal);
        }

        #[test]
        fn should_neverPanic_when_decodingArbitraryBytes(data: Vec<u8>) {
            let _ = decode_number(&data);
        }
    }
}
