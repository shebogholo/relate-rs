use relate_common::Error;

const SIGN_BIT: u8 = 0x80;

pub fn decode_binary_double(raw: &[u8]) -> Result<f64, Error> {
    let bytes: [u8; 8] = raw.try_into().map_err(|_| {
        Error::decode(format!(
            "BINARY_DOUBLE value has {} bytes, expected 8",
            raw.len()
        ))
    })?;
    Ok(f64::from_bits(u64::from_be_bytes(from_oracle_order(bytes))))
}

pub fn decode_binary_float(raw: &[u8]) -> Result<f32, Error> {
    let bytes: [u8; 4] = raw.try_into().map_err(|_| {
        Error::decode(format!(
            "BINARY_FLOAT value has {} bytes, expected 4",
            raw.len()
        ))
    })?;
    Ok(f32::from_bits(u32::from_be_bytes(from_oracle_order(bytes))))
}

pub fn encode_binary_double(value: f64) -> Vec<u8> {
    to_oracle_order(value.to_bits().to_be_bytes()).to_vec()
}

pub fn encode_binary_float(value: f32) -> Vec<u8> {
    to_oracle_order(value.to_bits().to_be_bytes()).to_vec()
}

fn from_oracle_order<const N: usize>(mut bytes: [u8; N]) -> [u8; N] {
    if bytes.first().is_some_and(|first| first & SIGN_BIT != 0) {
        if let Some(first) = bytes.first_mut() {
            *first &= !SIGN_BIT;
        }
    } else {
        bytes.iter_mut().for_each(|byte| *byte = !*byte);
    }
    bytes
}

fn to_oracle_order<const N: usize>(mut bytes: [u8; N]) -> [u8; N] {
    if bytes.first().is_some_and(|first| first & SIGN_BIT == 0) {
        if let Some(first) = bytes.first_mut() {
            *first |= SIGN_BIT;
        }
    } else {
        bytes.iter_mut().for_each(|byte| *byte = !*byte);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn should_roundTripDoubles_when_encoded(value: f64) {
            let decoded = decode_binary_double(&encode_binary_double(value)).unwrap();
            proptest::prop_assert_eq!(decoded.to_bits(), value.to_bits());
        }

        #[test]
        fn should_roundTripFloats_when_encoded(value: f32) {
            let decoded = decode_binary_float(&encode_binary_float(value)).unwrap();
            proptest::prop_assert_eq!(decoded.to_bits(), value.to_bits());
        }
    }

    #[test]
    fn should_preserveOrdering_when_comparingEncodedBytes() {
        let values = [-2.5f64, -1.0, 0.0, 1.0, 2.5];
        let encoded: Vec<Vec<u8>> = values
            .iter()
            .map(|value| encode_binary_double(*value))
            .collect();

        assert!(encoded.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
