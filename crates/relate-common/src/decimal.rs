use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::error::{Error, ErrorKind};

const MAX_EXPONENT_MAGNITUDE: i64 = 1_000_000;

#[derive(Clone, Default)]
pub struct Decimal {
    is_negative: bool,
    digits: Vec<u8>,
    exponent: i32,
    display_scale: u32,
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.is_negative == other.is_negative
            && self.digits == other.digits
            && self.exponent == other.exponent
    }
}

impl Eq for Decimal {}

impl std::hash::Hash for Decimal {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.is_negative.hash(state);
        self.digits.hash(state);
        self.exponent.hash(state);
    }
}

impl Decimal {
    pub const fn zero() -> Self {
        Self {
            is_negative: false,
            digits: Vec::new(),
            exponent: 0,
            display_scale: 0,
        }
    }

    pub fn from_parts(is_negative: bool, digits: Vec<u8>, exponent: i32) -> Result<Self, Error> {
        if digits.iter().any(|digit| *digit > 9) {
            return Err(Error::new(
                ErrorKind::DataError,
                "decimal digit out of range 0..=9",
            ));
        }
        Self::normalized(is_negative, digits, i64::from(exponent))
    }

    fn normalized(is_negative: bool, mut digits: Vec<u8>, exponent: i64) -> Result<Self, Error> {
        let leading = digits.iter().take_while(|digit| **digit == 0).count();
        digits.drain(..leading);
        let trailing = digits.iter().rev().take_while(|digit| **digit == 0).count();
        digits.truncate(digits.len() - trailing);
        if digits.is_empty() {
            return Ok(Self::zero());
        }
        let exponent = exponent + trailing as i64;
        if exponent.abs() > MAX_EXPONENT_MAGNITUDE {
            return Err(Error::new(
                ErrorKind::DataError,
                "decimal exponent out of range",
            ));
        }
        Ok(Self {
            is_negative,
            digits,
            exponent: exponent as i32,
            display_scale: 0,
        })
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.is_negative
    }

    pub fn digits(&self) -> &[u8] {
        &self.digits
    }

    pub fn exponent(&self) -> i32 {
        self.exponent
    }

    pub fn scale(&self) -> u32 {
        self.display_scale.max(self.natural_scale())
    }

    fn natural_scale(&self) -> u32 {
        if self.exponent < 0 {
            self.exponent.unsigned_abs()
        } else {
            0
        }
    }

    pub fn with_scale(mut self, scale: u32) -> Result<Self, Error> {
        if scale < self.natural_scale() {
            return Err(Error::new(
                ErrorKind::DataError,
                format!("cannot show {self} with {scale} decimal places without rounding"),
            ));
        }
        if scale > MAX_EXPONENT_MAGNITUDE as u32 {
            return Err(Error::new(
                ErrorKind::DataError,
                "decimal scale out of range",
            ));
        }
        self.display_scale = scale;
        Ok(self)
    }

    pub fn is_integer(&self) -> bool {
        self.exponent >= 0
    }

    pub fn to_f64_lossy(&self) -> f64 {
        self.to_string().parse().unwrap_or(f64::NAN)
    }

    fn adjusted_exponent(&self) -> i64 {
        i64::from(self.exponent) + self.digits.len() as i64
    }

    fn to_u128_magnitude(&self) -> Option<u128> {
        if !self.is_integer() {
            return None;
        }
        let mut value: u128 = 0;
        for digit in &self.digits {
            value = value.checked_mul(10)?.checked_add(u128::from(*digit))?;
        }
        for _ in 0..self.exponent {
            value = value.checked_mul(10)?;
        }
        Some(value)
    }

    fn from_magnitude(is_negative: bool, mut magnitude: u128) -> Self {
        let mut digits = Vec::with_capacity(40);
        while magnitude > 0 {
            digits.push((magnitude % 10) as u8);
            magnitude /= 10;
        }
        digits.reverse();
        Self::normalized(is_negative, digits, 0).unwrap_or_default()
    }

    fn out_of_range(&self, target: &str) -> Error {
        Error::decode(format!("decimal value {self} does not fit in {target}"))
    }
}

impl fmt::Debug for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decimal({self})")
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            let mut text = String::from("0");
            pad_to_scale(&mut text, self.scale());
            return f.pad(&text);
        }
        let mut text = String::with_capacity(self.digits.len() + 8);
        if self.is_negative {
            text.push('-');
        }
        let digit_chars = self.digits.iter().map(|digit| char::from(b'0' + digit));
        if self.exponent >= 0 {
            text.extend(digit_chars);
            text.extend(std::iter::repeat_n('0', self.exponent as usize));
        } else {
            let integer_len = self.adjusted_exponent();
            if integer_len <= 0 {
                text.push_str("0.");
                text.extend(std::iter::repeat_n(
                    '0',
                    integer_len.unsigned_abs() as usize,
                ));
                text.extend(digit_chars);
            } else {
                for (i, digit) in digit_chars.enumerate() {
                    if i as i64 == integer_len {
                        text.push('.');
                    }
                    text.push(digit);
                }
            }
        }
        pad_to_scale(&mut text, self.scale());
        f.pad(&text)
    }
}

fn pad_to_scale(text: &mut String, scale: u32) {
    let shown = text.find('.').map_or(0, |dot| text.len() - dot - 1);
    let missing = (scale as usize).saturating_sub(shown);
    if missing == 0 {
        return;
    }
    if shown == 0 {
        text.push('.');
    }
    text.extend(std::iter::repeat_n('0', missing));
}

impl FromStr for Decimal {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let invalid = || {
            Error::new(
                ErrorKind::DataError,
                format!("invalid decimal literal {input:?}"),
            )
        };
        let (is_negative, body) = match input.as_bytes().first() {
            Some(b'-') => (true, &input[1..]),
            Some(b'+') => (false, &input[1..]),
            _ => (false, input),
        };
        let (mantissa, exponent_part) = match body.find(['e', 'E']) {
            Some(at) => (&body[..at], Some(&body[at + 1..])),
            None => (body, None),
        };
        let mut exponent: i64 = match exponent_part {
            Some(text) => text.parse().map_err(|_| invalid())?,
            None => 0,
        };
        let (integer, fraction) = match mantissa.find('.') {
            Some(at) => (&mantissa[..at], &mantissa[at + 1..]),
            None => (mantissa, ""),
        };
        if integer.is_empty() && fraction.is_empty() {
            return Err(invalid());
        }
        let mut digits = Vec::with_capacity(integer.len() + fraction.len());
        for byte in integer.bytes().chain(fraction.bytes()) {
            if !byte.is_ascii_digit() {
                return Err(invalid());
            }
            digits.push(byte - b'0');
        }
        exponent = exponent
            .checked_sub(fraction.len() as i64)
            .ok_or_else(invalid)?;
        if exponent.abs() > MAX_EXPONENT_MAGNITUDE * 2 {
            return Err(invalid());
        }
        let scale = if exponent < 0 {
            exponent.unsigned_abs()
        } else {
            0
        };
        let parsed = Self::normalized(is_negative, digits, exponent)?;
        let scale = u32::try_from(scale).map_err(|_| invalid())?;
        parsed.with_scale(scale)
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let sign = |d: &Self| match (d.is_zero(), d.is_negative) {
            (true, _) => 0,
            (false, true) => -1,
            (false, false) => 1,
        };
        let by_sign = sign(self).cmp(&sign(other));
        if by_sign != Ordering::Equal || self.is_zero() {
            return by_sign;
        }
        let magnitude = self
            .adjusted_exponent()
            .cmp(&other.adjusted_exponent())
            .then_with(|| self.digits.cmp(&other.digits));
        if self.is_negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

macro_rules! signed_conversions {
    ($($ty:ty),*) => {$(
        impl From<$ty> for Decimal {
            fn from(value: $ty) -> Self {
                Self::from_magnitude(value < 0, value.unsigned_abs() as u128)
            }
        }

        impl TryFrom<&Decimal> for $ty {
            type Error = Error;

            fn try_from(value: &Decimal) -> Result<Self, Self::Error> {
                let magnitude = value.to_u128_magnitude().ok_or_else(|| value.out_of_range(stringify!($ty)))?;
                let converted = if value.is_negative {
                    0i128.checked_sub_unsigned(magnitude).and_then(|m| <$ty>::try_from(m).ok())
                } else {
                    <$ty>::try_from(magnitude).ok()
                };
                converted.ok_or_else(|| value.out_of_range(stringify!($ty)))
            }
        }
    )*};
}

macro_rules! unsigned_conversions {
    ($($ty:ty),*) => {$(
        impl From<$ty> for Decimal {
            fn from(value: $ty) -> Self {
                Self::from_magnitude(false, value as u128)
            }
        }

        impl TryFrom<&Decimal> for $ty {
            type Error = Error;

            fn try_from(value: &Decimal) -> Result<Self, Self::Error> {
                if value.is_negative {
                    return Err(value.out_of_range(stringify!($ty)));
                }
                value
                    .to_u128_magnitude()
                    .and_then(|m| <$ty>::try_from(m).ok())
                    .ok_or_else(|| value.out_of_range(stringify!($ty)))
            }
        }
    )*};
}

signed_conversions!(i8, i16, i32, i64, i128, isize);
unsigned_conversions!(u8, u16, u32, u64, u128, usize);

#[cfg(feature = "rust-decimal")]
impl TryFrom<&Decimal> for rust_decimal::Decimal {
    type Error = Error;

    fn try_from(value: &Decimal) -> Result<Self, Self::Error> {
        rust_decimal::Decimal::from_str_exact(&value.to_string())
            .map_err(|_| value.out_of_range("rust_decimal::Decimal"))
    }
}

#[cfg(feature = "rust-decimal")]
impl From<rust_decimal::Decimal> for Decimal {
    fn from(value: rust_decimal::Decimal) -> Self {
        value.to_string().parse().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(text: &str) -> Decimal {
        text.parse().expect("valid decimal")
    }

    #[test]
    fn should_normalizeTrailingZeros_when_parsing() {
        let value = dec("-123.4500");

        assert_eq!(value.digits(), &[1, 2, 3, 4, 5]);
        assert_eq!(value.exponent(), -2);
        assert_eq!(value.to_string(), "-123.4500");
        assert_eq!(value.scale(), 4);
    }

    #[test]
    fn should_formatWithoutExponent_when_displayed() {
        assert_eq!(dec("1e10").to_string(), "10000000000");
        assert_eq!(dec("1.5E-3").to_string(), "0.0015");
        assert_eq!(dec("0.000").to_string(), "0.000");
        assert_eq!(dec("+42").to_string(), "42");
    }

    #[test]
    fn should_rejectGarbage_when_parsing() {
        for text in ["", "-", ".", "1.2.3", "abc", "1e", "1e999999999999"] {
            assert!(text.parse::<Decimal>().is_err(), "{text}");
        }
    }

    #[test]
    fn should_failDecode_when_valueDoesNotFitTarget() {
        assert!(i8::try_from(&dec("128")).is_err());
        assert_eq!(i8::try_from(&dec("-128")).ok(), Some(-128));
        assert!(i64::try_from(&dec("1.5")).is_err());
        assert!(u32::try_from(&dec("-1")).is_err());
        assert_eq!(i128::try_from(&dec("1e30")).ok(), Some(10i128.pow(30)));
    }

    #[test]
    fn should_convertExtremes_when_valueIsIntegerBoundary() {
        assert_eq!(
            i128::try_from(&Decimal::from(i128::MIN)).ok(),
            Some(i128::MIN)
        );
        assert_eq!(
            i128::try_from(&Decimal::from(i128::MAX)).ok(),
            Some(i128::MAX)
        );
        assert_eq!(i64::try_from(&Decimal::from(i64::MIN)).ok(), Some(i64::MIN));
        assert_eq!(
            u128::try_from(&Decimal::from(u128::MAX)).ok(),
            Some(u128::MAX)
        );
        assert!(i128::try_from(&dec("-170141183460469231731687303715884105729")).is_err());
        assert!(u128::try_from(&dec("340282366920938463463374607431768211456")).is_err());
    }

    #[test]
    fn should_keepScale_when_parsedWithTrailingZeros() {
        let amount = dec("10.50");

        assert_eq!(amount.to_string(), "10.50");
        assert_eq!(amount.scale(), 2);
        assert_eq!(amount, dec("10.5"));
        assert_eq!(dec("0.00").to_string(), "0.00");
        assert_eq!(dec("-3.000").to_string(), "-3.000");
    }

    #[test]
    fn should_refuseScale_when_roundingWouldBeNeeded() {
        assert!(dec("1.25").with_scale(1).is_err());
        assert_eq!(dec("7").with_scale(2).unwrap().to_string(), "7.00");
    }

    #[test]
    fn should_hashEqually_when_onlyScaleDiffers() {
        use std::collections::HashSet;
        let set: HashSet<Decimal> = [dec("1.5"), dec("1.50")].into_iter().collect();

        assert_eq!(set.len(), 1);
    }

    #[test]
    fn should_orderNumerically_when_compared() {
        let mut values = [
            dec("10"),
            dec("-2"),
            dec("0"),
            dec("9.99"),
            dec("-10.5"),
            dec("0.001"),
        ];
        values.sort();
        let printed: Vec<String> = values.iter().map(ToString::to_string).collect();
        assert_eq!(printed, ["-10.5", "-2", "0", "0.001", "9.99", "10"]);
    }

    proptest::proptest! {
        #[test]
        fn should_roundTripIntegers_when_convertedBothWays(value: i128) {
            let decimal = Decimal::from(value);
            proptest::prop_assert_eq!(i128::try_from(&decimal).ok(), Some(value));
            proptest::prop_assert_eq!(decimal.to_string(), value.to_string());
        }

        #[test]
        fn should_roundTripText_when_parsedAndPrinted(integer: i64, fraction in 0u32..1_000_000) {
            let text = format!("{integer}.{fraction:06}");
            let reparsed: Decimal = dec(&dec(&text).to_string());
            proptest::prop_assert_eq!(reparsed, dec(&text));
        }
    }
}
