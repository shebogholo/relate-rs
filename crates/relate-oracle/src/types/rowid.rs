use relate_common::Error;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const SIX_BITS: u64 = 0x3f;
const PHYSICAL_ROWID_MARKER: u8 = 1;
const PHYSICAL_ROWID_LEN: usize = 13;
const LOGICAL_ROWID_PREFIX: char = '*';

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowidParts {
    pub rba: u32,
    pub partition_id: u16,
    pub block_num: u32,
    pub slot_num: u16,
}

pub fn encode_rowid(parts: &RowidParts) -> Option<String> {
    if *parts == RowidParts::default() {
        return None;
    }
    let mut out = String::with_capacity(18);
    push_base64(&mut out, u64::from(parts.rba), 6);
    push_base64(&mut out, u64::from(parts.partition_id), 3);
    push_base64(&mut out, u64::from(parts.block_num), 6);
    push_base64(&mut out, u64::from(parts.slot_num), 3);
    Some(out)
}

fn push_base64(out: &mut String, value: u64, size: usize) {
    for index in (0..size).rev() {
        let symbol = ((value >> (6 * index)) & SIX_BITS) as usize;
        out.push(symbol_char(symbol));
    }
}

fn symbol_char(symbol: usize) -> char {
    char::from(ALPHABET.get(symbol).copied().unwrap_or(b'A'))
}

pub fn decode_urowid(raw: &[u8]) -> Result<String, Error> {
    if raw.first() == Some(&PHYSICAL_ROWID_MARKER) && raw.len() >= PHYSICAL_ROWID_LEN {
        let be32 = |at: usize| {
            raw.get(at..at + 4)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                .map_or(0, u32::from_be_bytes)
        };
        let be16 = |at: usize| {
            raw.get(at..at + 2)
                .and_then(|bytes| <[u8; 2]>::try_from(bytes).ok())
                .map_or(0, u16::from_be_bytes)
        };
        let parts = RowidParts {
            rba: be32(1),
            partition_id: be16(5),
            block_num: be32(7),
            slot_num: be16(11),
        };
        return encode_rowid(&parts).ok_or_else(|| Error::decode("UROWID value is empty"));
    }
    let body = raw.get(1..).unwrap_or_default();
    let mut out = String::with_capacity(body.len() * 4 / 3 + 2);
    out.push(LOGICAL_ROWID_PREFIX);
    for chunk in body.chunks(3) {
        let b = [
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
        ];
        let n = (u32::from(b[0].unwrap_or(0)) << 16)
            | (u32::from(b[1].unwrap_or(0)) << 8)
            | u32::from(b[2].unwrap_or(0));
        let symbols = chunk.len() + 1;
        for index in 0..symbols {
            out.push(symbol_char(((n >> (18 - 6 * index)) & 0x3f) as usize));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_encodeEighteenCharacters_when_rowidValid() {
        let parts = RowidParts {
            rba: 73_000,
            partition_id: 12,
            block_num: 135,
            slot_num: 0,
        };

        let encoded = encode_rowid(&parts).unwrap();

        assert_eq!(encoded, "AAAR0oAAMAAAACHAAA");
    }

    #[test]
    fn should_returnNone_when_rowidEmpty() {
        assert_eq!(encode_rowid(&RowidParts::default()), None);
    }
}
