use std::collections::HashMap;

use aes::{Aes128, Aes192, Aes256};
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use md5::Md5;
use relate_common::{Error, ErrorKind};
use sha1::Sha1;
use sha2::{Sha512, digest::Digest};
use zeroize::Zeroizing;

use super::constants::{VERIFIER_TYPE_11G_1, VERIFIER_TYPE_11G_2, VERIFIER_TYPE_12C};

const BLOCK_SIZE: usize = 16;
const KEY_LEN_12C: usize = 32;
const KEY_LEN_11G: usize = 24;
const PASSWORD_KEY_LEN: usize = 64;
const SHA1_PADDING: [u8; 4] = [0; 4];
const SALT_LEN: usize = 16;
const SESSION_KEY_11G_LEN: usize = 48;
const SESSION_KEY_11G_XOR_START: usize = 16;
const SESSION_KEY_11G_XOR_END: usize = 40;
const MD5_SPLIT: usize = 16;
const SPEEDY_KEY_LEN: usize = 80;
const SERVER_RESPONSE_MARKER: &[u8] = b"SERVER_TO_CLIENT";
const SERVER_RESPONSE_RANGE: std::ops::Range<usize> = 16..32;
const SPEEDY_KEY_SALT_SUFFIX: &[u8] = b"AUTH_PBKDF2_SPEEDY_KEY";
pub const VERIFIER_ITERATIONS: std::ops::RangeInclusive<u32> = 4096..=1_000_000;
pub const SESSION_KEY_ITERATIONS: std::ops::RangeInclusive<u32> = 1..=100_000;

pub const KEY_VERIFIER_DATA: &str = "AUTH_VFR_DATA";
pub const KEY_SESSION_KEY: &str = "AUTH_SESSKEY";
pub const KEY_VGEN_COUNT: &str = "AUTH_PBKDF2_VGEN_COUNT";
pub const KEY_CSK_SALT: &str = "AUTH_PBKDF2_CSK_SALT";
pub const KEY_SDER_COUNT: &str = "AUTH_PBKDF2_SDER_COUNT";
pub const KEY_SERVER_RESPONSE: &str = "AUTH_SVR_RESPONSE";
pub const KEY_VERSION_NO: &str = "AUTH_VERSION_NO";
pub const KEY_SESSION_ID: &str = "AUTH_SESSION_ID";
pub const KEY_SERIAL_NUM: &str = "AUTH_SERIAL_NUM";

#[derive(Debug)]
pub struct Verifier {
    pub session_key_hex: String,
    pub speedy_key_hex: Option<String>,
    pub encrypted_password_hex: String,
    pub combo_key: Zeroizing<Vec<u8>>,
}

pub fn generate_verifier(
    password: &[u8],
    session_data: &HashMap<String, String>,
    verifier_type: u32,
) -> Result<Verifier, Error> {
    let verifier_data = hex_value(session_data, KEY_VERIFIER_DATA)?;
    let (password_hash, password_key, key_len) =
        password_hash(password, &verifier_data, session_data, verifier_type)?;
    let server_key = hex_value(session_data, KEY_SESSION_KEY)?;
    let server_part = Zeroizing::new(decrypt_cbc(&password_hash, &server_key)?);
    let client_part = Zeroizing::new(random_bytes(server_part.len())?);
    let encoded_client = encrypt_cbc(&password_hash, &client_part)?;
    let expected_len = if is_11g_verifier(verifier_type) {
        SESSION_KEY_11G_LEN
    } else {
        KEY_LEN_12C
    };
    if server_part.len() != expected_len {
        return Err(Error::new(
            ErrorKind::Authentication,
            format!(
                "server session key has {} bytes, but verifier type {verifier_type:#x} needs {expected_len}",
                server_part.len()
            ),
        ));
    }
    let (session_key_hex, combo_key) = if is_11g_verifier(verifier_type) {
        (
            hex_upper_prefix(&encoded_client, SESSION_KEY_11G_LEN * 2),
            combo_key_11g(&server_part, &client_part, key_len)?,
        )
    } else {
        let combo = combo_key_12c(&server_part, &client_part, session_data, key_len)?;
        (hex_upper_prefix(&encoded_client, KEY_LEN_12C * 2), combo)
    };
    let speedy_key_hex = match &password_key {
        Some(password_key) => Some(speedy_key(&combo_key, password_key)?),
        None => None,
    };
    let encrypted_password_hex = encrypt_password(&combo_key, password)?;
    Ok(Verifier {
        session_key_hex,
        speedy_key_hex,
        encrypted_password_hex,
        combo_key,
    })
}

type PasswordHash = (Zeroizing<Vec<u8>>, Option<Zeroizing<Vec<u8>>>, usize);

pub fn is_11g_verifier(verifier_type: u32) -> bool {
    matches!(verifier_type, VERIFIER_TYPE_11G_1 | VERIFIER_TYPE_11G_2)
}

fn password_hash(
    password: &[u8],
    verifier_data: &[u8],
    session_data: &HashMap<String, String>,
    verifier_type: u32,
) -> Result<PasswordHash, Error> {
    match verifier_type {
        VERIFIER_TYPE_12C => {
            let iterations = bounded_iterations(session_data, KEY_VGEN_COUNT, VERIFIER_ITERATIONS)?;
            let mut salt = verifier_data.to_vec();
            salt.extend_from_slice(SPEEDY_KEY_SALT_SUFFIX);
            let password_key =
                Zeroizing::new(derive_key(password, &salt, PASSWORD_KEY_LEN, iterations));
            let mut hasher = Sha512::new();
            hasher.update(password_key.as_slice());
            hasher.update(verifier_data);
            let mut hash = hasher.finalize().to_vec();
            hash.truncate(KEY_LEN_12C);
            Ok((Zeroizing::new(hash), Some(password_key), KEY_LEN_12C))
        }
        VERIFIER_TYPE_11G_1 | VERIFIER_TYPE_11G_2 => {
            let mut hasher = Sha1::new();
            hasher.update(password);
            hasher.update(verifier_data);
            let mut hash = hasher.finalize().to_vec();
            hash.extend_from_slice(&SHA1_PADDING);
            Ok((Zeroizing::new(hash), None, KEY_LEN_11G))
        }
        other => Err(Error::new(
            ErrorKind::Authentication,
            format!(
                "the server uses password verifier type {other:#x}, which is not supported: only 11g and 12c verifiers are"
            ),
        )),
    }
}

fn combo_key_11g(
    server_part: &[u8],
    client_part: &[u8],
    key_len: usize,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let range = SESSION_KEY_11G_XOR_START..SESSION_KEY_11G_XOR_END;
    let server = server_part
        .get(range.clone())
        .ok_or_else(|| auth_protocol("server session key is too short"))?;
    let client = client_part
        .get(range)
        .ok_or_else(|| auth_protocol("client session key is too short"))?;
    let mixed: Zeroizing<Vec<u8>> =
        Zeroizing::new(server.iter().zip(client).map(|(a, b)| a ^ b).collect());
    let (first, second) = mixed.split_at(MD5_SPLIT);
    let mut key = Md5::digest(first).to_vec();
    key.extend_from_slice(&Md5::digest(second));
    key.truncate(key_len);
    Ok(Zeroizing::new(key))
}

fn combo_key_12c(
    server_part: &[u8],
    client_part: &[u8],
    session_data: &HashMap<String, String>,
    key_len: usize,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let salt = hex_value(session_data, KEY_CSK_SALT)?;
    let iterations = bounded_iterations(session_data, KEY_SDER_COUNT, SESSION_KEY_ITERATIONS)?;
    let client = client_part
        .get(..key_len)
        .ok_or_else(|| auth_protocol("client session key is too short"))?;
    let server = server_part
        .get(..key_len)
        .ok_or_else(|| auth_protocol("server session key is too short"))?;
    let mut temp = Zeroizing::new(client.to_vec());
    temp.extend_from_slice(server);
    let temp_hex = Zeroizing::new(hex_upper(&temp));
    Ok(Zeroizing::new(derive_key(
        temp_hex.as_bytes(),
        &salt,
        key_len,
        iterations,
    )))
}

fn speedy_key(combo_key: &[u8], password_key: &[u8]) -> Result<String, Error> {
    let mut plain = Zeroizing::new(random_bytes(SALT_LEN)?);
    plain.extend_from_slice(password_key);
    let encrypted = encrypt_cbc(combo_key, &plain)?;
    Ok(hex_upper(
        encrypted.get(..SPEEDY_KEY_LEN).unwrap_or(&encrypted),
    ))
}

fn encrypt_password(combo_key: &[u8], password: &[u8]) -> Result<String, Error> {
    let mut plain = Zeroizing::new(random_bytes(SALT_LEN)?);
    plain.extend_from_slice(password);
    Ok(hex_upper(&encrypt_cbc(combo_key, &plain)?))
}

pub fn verify_server_response(
    combo_key: &[u8],
    session_data: &HashMap<String, String>,
) -> Result<(), Error> {
    let encoded = hex_value(session_data, KEY_SERVER_RESPONSE)?;
    let response = decrypt_cbc(combo_key, &encoded)?;
    if response.get(SERVER_RESPONSE_RANGE) == Some(SERVER_RESPONSE_MARKER) {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::Authentication,
            "the server failed to prove it knows the password verifier; the connection was not completed",
        ))
    }
}

pub fn derive_key(password: &[u8], salt: &[u8], len: usize, iterations: u32) -> Vec<u8> {
    let mut out = vec![0u8; len];
    pbkdf2::pbkdf2_hmac::<Sha512>(password, salt, iterations, &mut out);
    out
}

fn random_bytes(len: usize) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; len];
    getrandom::fill(&mut out).map_err(|error| {
        Error::new(
            ErrorKind::Authentication,
            format!("system random generator failed: {error}"),
        )
    })?;
    Ok(out)
}

macro_rules! with_aes {
    ($key:expr, $cipher:ident => $body:expr) => {
        match $key.len() {
            16 => {
                type $cipher = Aes128;
                $body
            }
            24 => {
                type $cipher = Aes192;
                $body
            }
            32 => {
                type $cipher = Aes256;
                $body
            }
            other => Err(auth_protocol(&format!(
                "unsupported AES key length {other}"
            ))),
        }
    };
}

pub fn encrypt_cbc(key: &[u8], plain: &[u8]) -> Result<Vec<u8>, Error> {
    let padding = BLOCK_SIZE - plain.len() % BLOCK_SIZE;
    let mut data = plain.to_vec();
    data.resize(plain.len() + padding, padding as u8);
    with_aes!(key, Cipher => {
        let mut encryptor = cbc::Encryptor::<Cipher>::new_from_slices(key, &[0u8; BLOCK_SIZE])
            .map_err(|_| auth_protocol("invalid AES key"))?;
        for chunk in data.chunks_mut(BLOCK_SIZE) {
            let mut block = Default::default();
            copy_block(&mut block, chunk);
            encryptor.encrypt_block(&mut block);
            chunk.copy_from_slice(&block);
        }
        Ok(data)
    })
}

pub fn decrypt_cbc(key: &[u8], encrypted: &[u8]) -> Result<Vec<u8>, Error> {
    if encrypted.is_empty() || !encrypted.len().is_multiple_of(BLOCK_SIZE) {
        return Err(auth_protocol(
            "encrypted value is not a whole number of AES blocks",
        ));
    }
    let mut data = encrypted.to_vec();
    with_aes!(key, Cipher => {
        let mut decryptor = cbc::Decryptor::<Cipher>::new_from_slices(key, &[0u8; BLOCK_SIZE])
            .map_err(|_| auth_protocol("invalid AES key"))?;
        for chunk in data.chunks_mut(BLOCK_SIZE) {
            let mut block = Default::default();
            copy_block(&mut block, chunk);
            decryptor.decrypt_block(&mut block);
            chunk.copy_from_slice(&block);
        }
        Ok(data)
    })
}

fn copy_block<B: AsMut<[u8]>>(block: &mut B, chunk: &[u8]) {
    block.as_mut().copy_from_slice(chunk);
}

fn auth_protocol(message: &str) -> Error {
    Error::new(
        ErrorKind::Authentication,
        format!("authentication failed: {message}"),
    )
}

fn session_value<'a>(data: &'a HashMap<String, String>, key: &str) -> Result<&'a str, Error> {
    data.get(key)
        .map(String::as_str)
        .ok_or_else(|| auth_protocol(&format!("server did not send {key}")))
}

fn hex_value(data: &HashMap<String, String>, key: &str) -> Result<Vec<u8>, Error> {
    decode_hex(session_value(data, key)?)
        .ok_or_else(|| auth_protocol(&format!("server sent {key} that is not hexadecimal")))
}

fn bounded_iterations(
    data: &HashMap<String, String>,
    key: &str,
    allowed: std::ops::RangeInclusive<u32>,
) -> Result<u32, Error> {
    let iterations = numeric_value(data, key)?;
    if allowed.contains(&iterations) {
        return Ok(iterations);
    }
    Err(auth_protocol(&format!(
        "server asked for {iterations} PBKDF2 iterations in {key}, outside the accepted range {}..={}",
        allowed.start(),
        allowed.end()
    )))
}

fn numeric_value(data: &HashMap<String, String>, key: &str) -> Result<u32, Error> {
    session_value(data, key)?
        .trim()
        .parse()
        .map_err(|_| auth_protocol(&format!("server sent {key} that is not a number")))
}

pub fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| {
            text.get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect()
}

pub fn hex_upper(data: &[u8]) -> String {
    const HEX_RADIX: u32 = 16;
    let digit = |nibble: u8| {
        char::from_digit(u32::from(nibble), HEX_RADIX)
            .unwrap_or('0')
            .to_ascii_uppercase()
    };
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push(digit(byte >> 4));
        out.push(digit(byte & 0x0f));
    }
    out
}

fn hex_upper_prefix(data: &[u8], len: usize) -> String {
    let mut text = hex_upper(data);
    text.truncate(len);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_roundTripCbc_when_keyIs256Bits() {
        let key = [7u8; 32];
        let plain = b"exactly sixteen!";

        let encrypted = encrypt_cbc(&key, plain).unwrap();
        let decrypted = decrypt_cbc(&key, &encrypted).unwrap();

        assert_eq!(encrypted.len(), 32);
        assert_eq!(&decrypted[..16], plain);
        assert_eq!(&decrypted[16..], &[16u8; 16]);
    }

    #[test]
    fn should_matchPbkdf2Vector_when_derivingKey() {
        let derived = derive_key(b"password", b"salt", 64, 1);

        assert_eq!(
            hex_upper(&derived[..16]),
            "867F70CF1ADE02CFF3752599A3A53DC4"
        );
    }

    #[test]
    fn should_roundTripHex_when_encodedAndDecoded() {
        assert_eq!(
            decode_hex(&hex_upper(&[0, 15, 255])),
            Some(vec![0, 15, 255])
        );
        assert_eq!(decode_hex("ZZ"), None);
        assert_eq!(decode_hex("ABC"), None);
    }

    #[test]
    fn should_rejectUnknownVerifier_when_typeUnsupported() {
        let mut data = HashMap::new();
        data.insert(KEY_VERIFIER_DATA.to_owned(), "00".to_owned());

        let error = generate_verifier(b"pw", &data, 0x1234).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Authentication);
    }

    fn session_data_with(vgen: &str, sder: &str) -> HashMap<String, String> {
        let mut data = HashMap::new();
        data.insert(KEY_VERIFIER_DATA.to_owned(), hex_upper(&[3u8; 16]));
        data.insert(KEY_SESSION_KEY.to_owned(), hex_upper(&[1u8; 32]));
        data.insert(KEY_VGEN_COUNT.to_owned(), vgen.to_owned());
        data.insert(KEY_CSK_SALT.to_owned(), hex_upper(&[5u8; 16]));
        data.insert(KEY_SDER_COUNT.to_owned(), sder.to_owned());
        data
    }

    #[test]
    fn should_rejectVerifierIterations_when_outsideBounds() {
        for vgen in ["4095", "1000001", "4294967295", "0"] {
            let error = generate_verifier(b"pw", &session_data_with(vgen, "3"), VERIFIER_TYPE_12C)
                .unwrap_err();

            assert_eq!(error.kind(), ErrorKind::Authentication, "{vgen}");
            assert!(error.to_string().contains("PBKDF2 iterations"), "{error}");
        }
    }

    #[test]
    fn should_rejectSessionKeyIterations_when_outsideBounds() {
        for sder in ["0", "100001", "4294967295"] {
            let error = combo_key_12c(
                &[9u8; 32],
                &[8u8; 32],
                &session_data_with("4096", sder),
                KEY_LEN_12C,
            )
            .unwrap_err();

            assert_eq!(error.kind(), ErrorKind::Authentication, "{sder}");
        }
    }

    #[test]
    fn should_acceptIterations_when_atBounds() {
        let data = session_data_with("4096", "100000");

        assert!(bounded_iterations(&data, KEY_VGEN_COUNT, VERIFIER_ITERATIONS).is_ok());
        assert!(bounded_iterations(&data, KEY_SDER_COUNT, SESSION_KEY_ITERATIONS).is_ok());
        let data = session_data_with("1000000", "1");
        assert!(bounded_iterations(&data, KEY_VGEN_COUNT, VERIFIER_ITERATIONS).is_ok());
        assert!(bounded_iterations(&data, KEY_SDER_COUNT, SESSION_KEY_ITERATIONS).is_ok());
    }

    #[test]
    fn should_refuseHandshake_when_12cSessionKeyHas11gLength() {
        let password = b"tiger";
        let verifier_data = [3u8; 16];
        let mut salt = verifier_data.to_vec();
        salt.extend_from_slice(SPEEDY_KEY_SALT_SUFFIX);
        let password_key = derive_key(password, &salt, 64, 4096);
        let mut hasher = Sha512::new();
        hasher.update(&password_key);
        hasher.update(verifier_data);
        let password_hash = hasher.finalize()[..32].to_vec();
        let encrypted_server = encrypt_cbc(&password_hash, &[9u8; 48]).unwrap();
        let mut data = HashMap::new();
        data.insert(KEY_VERIFIER_DATA.to_owned(), hex_upper(&verifier_data));
        data.insert(
            KEY_SESSION_KEY.to_owned(),
            hex_upper(&encrypted_server[..48]),
        );
        data.insert(KEY_VGEN_COUNT.to_owned(), "4096".to_owned());
        data.insert(KEY_CSK_SALT.to_owned(), hex_upper(&[5u8; 16]));
        data.insert(KEY_SDER_COUNT.to_owned(), "3".to_owned());

        let error = generate_verifier(password, &data, VERIFIER_TYPE_12C).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Authentication);
    }

    #[test]
    fn should_completeHandshake_when_serverSimulated12c() {
        let password = b"tiger";
        let verifier_data = [3u8; 16];
        let mut salt = verifier_data.to_vec();
        salt.extend_from_slice(SPEEDY_KEY_SALT_SUFFIX);
        let password_key = derive_key(password, &salt, 64, 4096);
        let mut hasher = Sha512::new();
        hasher.update(&password_key);
        hasher.update(verifier_data);
        let password_hash = hasher.finalize()[..32].to_vec();
        let server_part = [9u8; 32];
        let encrypted_server = encrypt_cbc(&password_hash, &server_part).unwrap();
        let mut data = HashMap::new();
        data.insert(KEY_VERIFIER_DATA.to_owned(), hex_upper(&verifier_data));
        data.insert(
            KEY_SESSION_KEY.to_owned(),
            hex_upper(&encrypted_server[..32]),
        );
        data.insert(KEY_VGEN_COUNT.to_owned(), "4096".to_owned());
        data.insert(KEY_CSK_SALT.to_owned(), hex_upper(&[5u8; 16]));
        data.insert(KEY_SDER_COUNT.to_owned(), "3".to_owned());

        let verifier = generate_verifier(password, &data, VERIFIER_TYPE_12C).unwrap();

        assert_eq!(verifier.session_key_hex.len(), 64);
        assert_eq!(verifier.speedy_key_hex.as_ref().map(String::len), Some(160));
        let decrypted = decrypt_cbc(
            &verifier.combo_key,
            &decode_hex(&verifier.encrypted_password_hex).unwrap(),
        )
        .unwrap();
        assert_eq!(&decrypted[16..21], password);
    }
}
