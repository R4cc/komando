//! FTPS server certificates (ADR 0023): accepted when an authority vouches for them as a web
//! browser would, or, for the self-signed certificates FTP servers on NAS boxes, routers and
//! appliances mostly have, trusted on first use like an SSH Host Key.
//!
//! The check happens during the TLS handshake, before the user name or password is sent. A
//! certificate no authority vouches for and that isn't the one trusted for the server fails
//! the handshake; the Session then shows it to the user and, if they trust it, connects again
//! with it pinned. Data connections present the same certificate and are checked the same way.
//!
//! Trusted certificates are kept as RDP's are (`desktop::trust`): one line per server,
//! `address:port SHA256:<base64>`.

use std::sync::{Arc, Mutex, OnceLock};

use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::client::{Resumption, WebPkiServerVerifier};
use tokio_rustls::rustls::crypto::{self, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

pub use crate::desktop::trust::{Known, check, fingerprint, trust, trusted};

/// The file trusted FTPS certificates are kept in, in the data folder.
pub const FILE: &str = "ftp_certificates";

/// The authorities a server's certificate may be signed by: the system's, which include a
/// company's own, and Mozilla's for a system that has none.
fn authorities() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let native = rustls_native_certs::load_native_certs();
            for err in &native.errors {
                log::warn!("reading the system's certificate authorities: {err}");
            }
            let (_, ignored) = roots.add_parsable_certificates(native.certs);
            if ignored > 0 {
                log::debug!("{ignored} of the system's certificate authorities couldn't be read");
            }
            Arc::new(roots)
        })
        .clone()
}

/// Checks a server's certificate: an authority's word for it, or the fingerprint trusted for
/// the server. Signatures are checked by ring either way.
#[derive(Debug)]
struct Verifier {
    authorities: Arc<WebPkiServerVerifier>,
    provider: Arc<CryptoProvider>,
    /// The fingerprint trusted for this server, if any.
    pinned: Option<String>,
    /// The certificate the last handshake refused, for the user to decide on.
    refused: Mutex<Option<CertificateDer<'static>>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.pinned.as_deref() == Some(fingerprint(end_entity).as_str()) {
            return Ok(ServerCertVerified::assertion());
        }
        let checked = self.authorities.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        if checked.is_err() {
            *self.refused.lock().unwrap_or_else(|e| e.into_inner()) = Some(end_entity.clone().into_owned());
        }
        checked
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS settings and certificate verification for one FTP server.
#[derive(Clone)]
pub struct Tls {
    config: Arc<ClientConfig>,
    verifier: Arc<Verifier>,
}

impl Tls {
    /// `pinned`: the fingerprint of the certificate trusted for the server, if any.
    pub fn new(pinned: Option<String>) -> anyhow::Result<Self> {
        let provider = Arc::new(crypto::ring::default_provider());
        let authorities = WebPkiServerVerifier::builder_with_provider(authorities(), provider.clone()).build()?;
        let verifier = Arc::new(Verifier { authorities, provider: provider.clone(), pinned, refused: Mutex::default() });
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        Ok(Self { config: Arc::new(config), verifier })
    }

    /// A connector for a control connection and its data sockets. Servers can require the
    /// data handshake to resume that control connection's TLS session. A shared cache could
    /// instead offer a ticket from a different control connection in the pool.
    pub(super) fn connector(&self) -> TlsConnector {
        let mut config = self.config.as_ref().clone();
        config.resumption = Resumption::default();
        TlsConnector::from(Arc::new(config))
    }

    /// The certificate the last handshake refused, if it was refused for its certificate.
    pub fn take_refused(&self) -> Option<CertificateDer<'static>> {
        self.verifier.refused.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn self_signed() -> CertificateDer<'static> {
        // Any bytes do for the fingerprint; the authorities can't parse them, so refuse them.
        CertificateDer::from(b"not a certificate".to_vec())
    }

    #[test]
    fn an_unknown_certificate_is_refused_and_kept_for_the_user() {
        let tls = Tls::new(None).unwrap();
        let cert = self_signed();
        let name = ServerName::try_from("nas.local").unwrap();
        let checked = tls.verifier.verify_server_cert(&cert, &[], &name, &[], UnixTime::now());
        assert!(checked.is_err());
        assert_eq!(tls.take_refused(), Some(cert));
        assert_eq!(tls.take_refused(), None, "taken once");
    }

    #[test]
    fn the_pinned_certificate_is_accepted_whatever_its_name() {
        let cert = self_signed();
        let tls = Tls::new(Some(fingerprint(&cert))).unwrap();
        let name = ServerName::try_from("10.0.0.9").unwrap();
        assert!(tls.verifier.verify_server_cert(&cert, &[], &name, &[], UnixTime::now()).is_ok());
        assert_eq!(tls.take_refused(), None);
    }

    #[test]
    fn another_certificate_than_the_pinned_one_is_refused() {
        let tls = Tls::new(Some("SHA256:something-else".into())).unwrap();
        let name = ServerName::try_from("nas.local").unwrap();
        assert!(tls.verifier.verify_server_cert(&self_signed(), &[], &name, &[], UnixTime::now()).is_err());
    }
}
