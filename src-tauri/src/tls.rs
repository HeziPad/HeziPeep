//! TLS for QUIC without any certificate authority.
//!
//! Every device presents a self-signed certificate made from its Ed25519 identity key.
//! The device id is a hash of that key, so:
//! - when dialing, we require the server's key to hash to the id we meant to reach;
//! - when accepting, we compute the client's id from its key.
//! On top of that, the first key seen for an id is pinned (see `store`).

use crate::identity;
use anyhow::{anyhow, Result};
use ed25519_dalek::SigningKey;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls13_signature, CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use std::sync::Arc;

pub const ALPN: &[u8] = b"heziboop/1";
pub const SERVER_NAME: &str = "heziboop";

/// DER prefix of an Ed25519 SubjectPublicKeyInfo; the 32 key bytes follow it.
const ED25519_SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

pub struct Credentials {
    pub cert: CertificateDer<'static>,
    pkcs8: Vec<u8>,
}

impl Credentials {
    pub fn new(key: &SigningKey) -> Result<Self> {
        let pkcs8 = pkcs8_v2(key);
        let kp = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(
            &PrivatePkcs8KeyDer::from(pkcs8.as_slice()),
            &rcgen::PKCS_ED25519,
        )?;
        let cert = rcgen::CertificateParams::new(vec![SERVER_NAME.to_string()])?.self_signed(&kp)?;
        Ok(Self { cert: cert.der().clone(), pkcs8 })
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8.clone()))
    }
}

/// PKCS#8 v2 (RFC 8410) encoding of an Ed25519 key, with the public key included.
fn pkcs8_v2(key: &SigningKey) -> Vec<u8> {
    let mut v = vec![
        0x30, 0x53, 0x02, 0x01, 0x01, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    ];
    v.extend_from_slice(&key.to_bytes());
    v.extend_from_slice(&[0xa1, 0x23, 0x03, 0x21, 0x00]);
    v.extend_from_slice(&key.verifying_key().to_bytes());
    v
}

/// The Ed25519 public key inside a certificate.
pub fn public_key(cert: &[u8]) -> Option<[u8; 32]> {
    let pos = cert.windows(ED25519_SPKI_PREFIX.len()).position(|w| w == ED25519_SPKI_PREFIX)?;
    cert.get(pos + 12..pos + 44)?.try_into().ok()
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn algs() -> WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

pub fn server_config(creds: &Credentials) -> Result<rustls::ServerConfig> {
    let mut c = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(AnyDeviceVerifier { algs: algs() }))
        .with_single_cert(vec![creds.cert.clone()], creds.key())?;
    c.alpn_protocols = vec![ALPN.to_vec()];
    Ok(c)
}

pub fn client_config(creds: &Credentials, expected_id: &str) -> Result<rustls::ClientConfig> {
    let mut c = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(DeviceVerifier { expected_id: expected_id.to_string(), algs: algs() }))
        .with_client_auth_cert(vec![creds.cert.clone()], creds.key())?;
    c.alpn_protocols = vec![ALPN.to_vec()];
    Ok(c)
}

fn bad(msg: &str) -> rustls::Error {
    rustls::Error::General(msg.to_string())
}

/// Client side: the server must be the device we meant to reach.
#[derive(Debug)]
struct DeviceVerifier {
    expected_id: String,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for DeviceVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let pk = public_key(end_entity).ok_or_else(|| bad("peer certificate has no Ed25519 key"))?;
        if identity::device_id(&pk) != self.expected_id {
            return Err(bad("peer key does not match its device id"));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(bad("TLS 1.2 is not supported"))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// Server side: any device may connect; its id is derived from its key afterwards.
#[derive(Debug)]
struct AnyDeviceVerifier {
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for AnyDeviceVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(&self, end_entity: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        public_key(end_entity).ok_or_else(|| bad("peer certificate has no Ed25519 key"))?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(bad("TLS 1.2 is not supported"))
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
}

/// The verified public key of the other side of an established connection.
pub fn peer_key(conn: &quinn::Connection) -> Result<[u8; 32]> {
    let certs = conn
        .peer_identity()
        .and_then(|any| any.downcast::<Vec<CertificateDer<'static>>>().ok())
        .ok_or_else(|| anyhow!("peer sent no certificate"))?;
    let cert = certs.first().ok_or_else(|| anyhow!("peer sent no certificate"))?;
    public_key(cert).ok_or_else(|| anyhow!("peer certificate has no Ed25519 key"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cert_carries_identity_key() {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let creds = Credentials::new(&key).unwrap();
        assert_eq!(public_key(&creds.cert), Some(key.verifying_key().to_bytes()));
        server_config(&creds).unwrap();
        client_config(&creds, "0123456789abcdef").unwrap();
    }
}
