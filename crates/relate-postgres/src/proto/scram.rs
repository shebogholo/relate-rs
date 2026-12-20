use hmac::{Hmac, KeyInit, Mac};
use relate_common::{Error, ErrorKind, base64_decode, base64_encode};
use sha2::{Digest, Sha256, Sha384, Sha512};
use zeroize::Zeroizing;

pub const SCRAM_SHA_256: &str = "SCRAM-SHA-256";
pub const SCRAM_SHA_256_PLUS: &str = "SCRAM-SHA-256-PLUS";
const NONCE_LEN: usize = 24;
const MIN_ITERATIONS: u32 = 4096;
const MAX_ITERATIONS: u32 = 10_000_000;
const GS2_NO_BINDING: &str = "n,,";
const GS2_CLIENT_SUPPORTS_BINDING: &str = "y,,";
const GS2_TLS_SERVER_END_POINT: &str = "p=tls-server-end-point,,";

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelBinding {
    Unsupported,
    ClientOnly,
    TlsServerEndPoint(Vec<u8>),
}

impl ChannelBinding {
    fn gs2_header(&self) -> &'static str {
        match self {
            Self::Unsupported => GS2_NO_BINDING,
            Self::ClientOnly => GS2_CLIENT_SUPPORTS_BINDING,
            Self::TlsServerEndPoint(_) => GS2_TLS_SERVER_END_POINT,
        }
    }

    fn cbind_input(&self) -> Vec<u8> {
        let mut input = self.gs2_header().as_bytes().to_vec();
        if let Self::TlsServerEndPoint(hash) = self {
            input.extend_from_slice(hash);
        }
        input
    }
}

#[derive(Debug)]
pub struct ScramClient {
    password: Zeroizing<String>,
    binding: ChannelBinding,
    client_nonce: String,
    client_first_bare: String,
    expected_server_signature: Option<Zeroizing<Vec<u8>>>,
}

impl ScramClient {
    pub fn new(password: &str, binding: ChannelBinding) -> Result<Self, Error> {
        let mut raw = [0u8; NONCE_LEN];
        getrandom::fill(&mut raw).map_err(|error| {
            Error::new(
                ErrorKind::Authentication,
                format!("cannot generate a SCRAM nonce: {error}"),
            )
        })?;
        Ok(Self::with_nonce("", password, binding, base64_encode(&raw)))
    }

    pub fn with_nonce(
        user: &str,
        password: &str,
        binding: ChannelBinding,
        client_nonce: String,
    ) -> Self {
        let client_first_bare = format!("n={user},r={client_nonce}");
        Self {
            password: Zeroizing::new(password.to_owned()),
            binding,
            client_nonce,
            client_first_bare,
            expected_server_signature: None,
        }
    }

    pub fn is_channel_bound(&self) -> bool {
        matches!(self.binding, ChannelBinding::TlsServerEndPoint(_))
    }

    pub fn client_first(&self) -> Vec<u8> {
        format!("{}{}", self.binding.gs2_header(), self.client_first_bare).into_bytes()
    }

    pub fn client_final(&mut self, server_first: &[u8]) -> Result<Vec<u8>, Error> {
        let server_first = std::str::from_utf8(server_first)
            .map_err(|_| auth_error("server-first message is not UTF-8"))?;
        let (nonce, salt, iterations) = parse_server_first(server_first)?;
        if !nonce.starts_with(&self.client_nonce) || nonce.len() <= self.client_nonce.len() {
            return Err(auth_error("server nonce does not extend the client nonce"));
        }
        let salted = salted_password(&self.password, &salt, iterations);
        let client_key = hmac(salted.as_ref(), b"Client Key")?;
        let stored_key = Sha256::digest(client_key.as_ref());
        let channel = base64_encode(&self.binding.cbind_input());
        let without_proof = format!("c={channel},r={nonce}");
        let auth_message = format!("{},{server_first},{without_proof}", self.client_first_bare);
        let client_signature = hmac(&stored_key, auth_message.as_bytes())?;
        let proof: Vec<u8> = client_key
            .iter()
            .zip(client_signature.iter())
            .map(|(k, s)| k ^ s)
            .collect();
        let server_key = hmac(salted.as_ref(), b"Server Key")?;
        self.expected_server_signature = Some(Zeroizing::new(
            hmac(server_key.as_ref(), auth_message.as_bytes())?.to_vec(),
        ));
        Ok(format!("{without_proof},p={}", base64_encode(&proof)).into_bytes())
    }

    pub fn verify_server_final(&self, server_final: &[u8]) -> Result<(), Error> {
        let text = std::str::from_utf8(server_final)
            .map_err(|_| auth_error("server-final message is not UTF-8"))?;
        if let Some(reason) = text.strip_prefix("e=") {
            return Err(auth_error(&format!(
                "server rejected SCRAM authentication: {reason}"
            )));
        }
        let signature = text
            .split(',')
            .find_map(|part| part.strip_prefix("v="))
            .and_then(base64_decode)
            .ok_or_else(|| auth_error("server-final message has no verifier"))?;
        let expected = self
            .expected_server_signature
            .as_ref()
            .ok_or_else(|| auth_error("server-final message arrived before client-final"))?;
        if !constant_time_eq(&signature, expected) {
            return Err(auth_error(
                "server signature does not match: the server does not know the password",
            ));
        }
        Ok(())
    }
}

fn parse_server_first(message: &str) -> Result<(&str, Vec<u8>, u32), Error> {
    let mut nonce = None;
    let mut salt = None;
    let mut iterations = None;
    for part in message.split(',') {
        if let Some(value) = part.strip_prefix("r=") {
            nonce = Some(value);
        } else if let Some(value) = part.strip_prefix("s=") {
            salt = base64_decode(value);
        } else if let Some(value) = part.strip_prefix("i=") {
            iterations = value.parse::<u32>().ok();
        } else if part.starts_with("m=") {
            return Err(auth_error("server requires an unsupported SCRAM extension"));
        }
    }
    let nonce = nonce.ok_or_else(|| auth_error("server-first message has no nonce"))?;
    let salt = salt.ok_or_else(|| auth_error("server-first message has no valid salt"))?;
    let iterations = iterations
        .filter(|count| (MIN_ITERATIONS..=MAX_ITERATIONS).contains(count))
        .ok_or_else(|| auth_error("server-first iteration count is missing or out of range"))?;
    Ok((nonce, salt, iterations))
}

fn salted_password(password: &str, salt: &[u8], iterations: u32) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0u8; 32]);
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, out.as_mut());
    out
}

fn hmac(key: &[u8], message: &[u8]) -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key)
        .map_err(|_| auth_error("HMAC key has an invalid length"))?;
    mac.update(message);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn auth_error(message: &str) -> Error {
    Error::new(ErrorKind::Authentication, message.to_owned())
}

const OID_SHA384_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_SHA512_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
const DER_SEQUENCE: u8 = 0x30;
const DER_OID: u8 = 0x06;

pub fn tls_server_end_point(certificate: &[u8]) -> Vec<u8> {
    match signature_algorithm(certificate) {
        Some(oid) if oid == OID_SHA384_RSA || oid == OID_ECDSA_SHA384 => {
            Sha384::digest(certificate).to_vec()
        }
        Some(oid) if oid == OID_SHA512_RSA || oid == OID_ECDSA_SHA512 => {
            Sha512::digest(certificate).to_vec()
        }
        _ => Sha256::digest(certificate).to_vec(),
    }
}

fn signature_algorithm(certificate: &[u8]) -> Option<&[u8]> {
    let (tag, certificate_body, _) = der_element(certificate)?;
    if tag != DER_SEQUENCE {
        return None;
    }
    let (_, _, after_tbs) = der_element(certificate_body)?;
    let (tag, algorithm, _) = der_element(after_tbs)?;
    if tag != DER_SEQUENCE {
        return None;
    }
    let (tag, oid, _) = der_element(algorithm)?;
    (tag == DER_OID).then_some(oid)
}

fn der_element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first & 0x80 == 0 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let (len_bytes, rest) = rest.split_at_checked(count)?;
        let len = len_bytes
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
        (len, rest)
    };
    let (content, after) = rest.split_at_checked(len)?;
    Some((tag, content, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_matchRfc7677Vector_when_computingProof() {
        let mut client = ScramClient::with_nonce(
            "user",
            "pencil",
            ChannelBinding::Unsupported,
            "rOprNGfwEbeRWgbNEkqO".into(),
        );
        let server_first = b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";

        let client_final = client.client_final(server_first).unwrap();

        let client_final = String::from_utf8(client_final).unwrap();
        assert_eq!(
            client_final,
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        let verified =
            client.verify_server_final(b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=");
        assert!(verified.is_ok());
    }

    #[test]
    fn should_rejectServer_when_signatureIsWrong() {
        let mut client = ScramClient::with_nonce(
            "",
            "pencil",
            ChannelBinding::Unsupported,
            "rOprNGfwEbeRWgbNEkqO".into(),
        );
        client
            .client_final(b"r=rOprNGfwEbeRWgbNEkqOxyz,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096")
            .unwrap();

        let verified =
            client.verify_server_final(b"v=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");

        assert_eq!(verified.unwrap_err().kind(), ErrorKind::Authentication);
    }

    #[test]
    fn should_rejectServer_when_nonceDoesNotExtendClientNonce() {
        let mut client =
            ScramClient::with_nonce("", "pencil", ChannelBinding::Unsupported, "abc".into());

        let result = client.client_final(b"r=xyz123,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096");

        assert!(result.is_err());
    }

    #[test]
    fn should_rejectServer_when_iterationsTooLow() {
        let mut client =
            ScramClient::with_nonce("", "pencil", ChannelBinding::Unsupported, "abc".into());

        let result = client.client_final(b"r=abcdef,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=1");

        assert!(result.is_err());
    }

    #[test]
    fn should_useBindingHeader_when_channelBindingActive() {
        let client = ScramClient::with_nonce(
            "",
            "p",
            ChannelBinding::TlsServerEndPoint(vec![1, 2]),
            "n".into(),
        );

        assert_eq!(client.client_first(), b"p=tls-server-end-point,,n=,r=n");
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_certificateIsArbitrary(data: Vec<u8>) {
            let _ = tls_server_end_point(&data);
        }
    }
}
