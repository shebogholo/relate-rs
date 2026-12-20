use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::error::{Error, ErrorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TlsMode {
    Disable,
    Prefer,
    Require,
    VerifyCa,
    VerifyFull,
    Insecure,
}

impl TlsMode {
    pub fn default_for_host(host: &str) -> Self {
        if is_local_host(host) {
            Self::Prefer
        } else {
            Self::VerifyFull
        }
    }

    pub fn is_required(self) -> bool {
        !matches!(self, Self::Disable | Self::Prefer)
    }

    pub fn parse(text: &str) -> Result<Self, Error> {
        match text.to_ascii_lowercase().as_str() {
            "disable" | "false" | "off" => Ok(Self::Disable),
            "prefer" | "allow" => Ok(Self::Prefer),
            "require" | "true" | "on" => Ok(Self::Require),
            "verify-ca" | "verify_ca" => Ok(Self::VerifyCa),
            "verify-full" | "verify_full" => Ok(Self::VerifyFull),
            "insecure" => Ok(Self::Insecure),
            other => Err(Error::config(format!(
                "unknown TLS mode {other:?}: use disable, prefer, require, verify-ca, verify-full or insecure"
            ))),
        }
    }
}

pub fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.starts_with('/')
}

#[derive(Clone, Default)]
pub struct TlsConfig {
    pub mode: Option<TlsMode>,
    pub root_certificates: Option<PathBuf>,
    pub use_native_roots: bool,
    pub client_certificate: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
    pub server_name: Option<String>,
    pub alpn: Vec<Vec<u8>>,
}

impl fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsConfig")
            .field("mode", &self.mode)
            .field("root_certificates", &self.root_certificates)
            .field("use_native_roots", &self.use_native_roots)
            .field("client_certificate", &self.client_certificate)
            .field("client_key", &self.client_key.as_ref().map(|_| "***"))
            .field("server_name", &self.server_name)
            .finish()
    }
}

impl TlsConfig {
    pub fn effective_mode(&self, host: &str) -> TlsMode {
        self.mode.unwrap_or_else(|| TlsMode::default_for_host(host))
    }

    pub fn client_config(&self, mode: TlsMode) -> Result<Arc<ClientConfig>, Error> {
        let provider = Arc::new(default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|error| tls_error("TLS protocol versions are not supported", error))?;
        let builder = match mode {
            TlsMode::Insecure => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerification(provider))),
            TlsMode::VerifyCa => {
                let inner = self.webpki_verifier(provider)?;
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(ChainOnly(inner)))
            }
            _ => builder.with_webpki_verifier(self.webpki_verifier(provider)?),
        };
        let mut config = match (&self.client_certificate, &self.client_key) {
            (Some(cert_path), Some(key_path)) => {
                let chain = load_certificates(cert_path)?;
                let key = PrivateKeyDer::from_pem_file(key_path).map_err(|error| {
                    Error::config(format!(
                        "cannot read TLS client key {}: {error}",
                        key_path.display()
                    ))
                })?;
                builder
                    .with_client_auth_cert(chain, key)
                    .map_err(|error| tls_error("TLS client certificate was rejected", error))?
            }
            (None, None) => builder.with_no_client_auth(),
            _ => {
                return Err(Error::config(
                    "TLS client certificate and key must be configured together",
                ));
            }
        };
        config.alpn_protocols = self.alpn.clone();
        Ok(Arc::new(config))
    }

    fn webpki_verifier(
        &self,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<Arc<WebPkiServerVerifier>, Error> {
        let roots = Arc::new(self.root_store()?);
        WebPkiServerVerifier::builder_with_provider(roots, provider)
            .build()
            .map_err(|error| tls_error("cannot build TLS certificate verifier", error))
    }

    fn root_store(&self) -> Result<RootCertStore, Error> {
        let mut store = RootCertStore::empty();
        if let Some(path) = &self.root_certificates {
            for certificate in load_certificates(path)? {
                store
                    .add(certificate)
                    .map_err(|error| tls_error("invalid root certificate", error))?;
            }
            return Ok(store);
        }
        if self.use_native_roots {
            add_native_roots(&mut store)?;
        } else {
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        Ok(store)
    }

    pub async fn connect(
        &self,
        tcp: TcpStream,
        host: &str,
        mode: TlsMode,
    ) -> Result<TlsStream<TcpStream>, Error> {
        let config = self.client_config(mode)?;
        let name = self
            .server_name
            .as_deref()
            .unwrap_or(host)
            .trim_matches(['[', ']']);
        let server_name = ServerName::try_from(name.to_owned())
            .map_err(|_| Error::config(format!("{name:?} is not a valid TLS server name")))?;
        TlsConnector::from(config)
            .connect(server_name, tcp)
            .await
            .map_err(|error| {
                Error::new(ErrorKind::Tls, format!("TLS handshake with {host} failed"))
                    .with_source(error)
            })
    }
}

fn default_provider() -> rustls::crypto::CryptoProvider {
    #[cfg(feature = "aws-lc-rs")]
    {
        rustls::crypto::aws_lc_rs::default_provider()
    }
    #[cfg(not(feature = "aws-lc-rs"))]
    #[allow(deprecated)]
    {
        rustls::crypto::ring::default_provider()
    }
}

fn load_certificates(path: &PathBuf) -> Result<Vec<CertificateDer<'static>>, Error> {
    let certificates = CertificateDer::pem_file_iter(path)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|error| {
            Error::config(format!(
                "cannot read certificates from {}: {error}",
                path.display()
            ))
        })?;
    if certificates.is_empty() {
        return Err(Error::config(format!(
            "no certificates found in {}",
            path.display()
        )));
    }
    Ok(certificates)
}

#[cfg(feature = "native-roots")]
fn add_native_roots(store: &mut RootCertStore) -> Result<(), Error> {
    let loaded = rustls_native_certs::load_native_certs();
    if loaded.certs.is_empty() {
        return Err(Error::new(
            ErrorKind::Tls,
            "no certificates found in the system trust store",
        ));
    }
    store.add_parsable_certificates(loaded.certs);
    Ok(())
}

#[cfg(not(feature = "native-roots"))]
fn add_native_roots(_store: &mut RootCertStore) -> Result<(), Error> {
    Err(Error::config(
        "system trust store requested but the native-roots feature is not enabled",
    ))
}

fn tls_error(context: &str, error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::new(ErrorKind::Tls, context.to_owned()).with_source(error)
}

#[derive(Debug)]
struct ChainOnly(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for ChainOnly {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self
            .0
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName))
            | Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            other => other,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[derive(Debug)]
struct NoVerification(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for NoVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_verifyFully_when_hostIsRemote() {
        assert_eq!(
            TlsMode::default_for_host("db.example.com"),
            TlsMode::VerifyFull
        );
        assert_eq!(TlsMode::default_for_host("localhost"), TlsMode::Prefer);
    }

    #[test]
    fn should_rejectUnknownMode_when_parsing() {
        assert!(TlsMode::parse("maybe").is_err());
        assert_eq!(
            TlsMode::parse("verify-full").ok(),
            Some(TlsMode::VerifyFull)
        );
    }

    #[test]
    fn should_buildClientConfig_when_modeIsVerifyFull() {
        let config = TlsConfig::default();

        assert!(config.client_config(TlsMode::VerifyFull).is_ok());
        assert!(config.client_config(TlsMode::Insecure).is_ok());
    }
}
