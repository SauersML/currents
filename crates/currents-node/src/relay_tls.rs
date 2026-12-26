//! Whose certificates the connection to a relay may have. First the list built into this program, the one browsers bring along.
//! Some companies open every TLS connection and close it again with a certificate of their own, which they have put on their
//! computers: browsers and our installer accept that, and so does this, for relays alone, unless the config has
//! `"system_certificates": false`. Whoever does it sees what a relay sees: which computers talk, when and how much. Letters
//! stay sealed, and other computers are known by their keys, never by a certificate.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayUrl, SecretKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};

<<<<<<< HEAD
/// Whether the last relay whose certificate was good had it from an issuer that only this computer's system knows.
static BY_SYSTEM: AtomicBool = AtomicBool::new(false);

/// Trial only, not for main: the relay of the lab has a certificate of its own, which counts as built in.
fn embedded() -> CaTlsConfig {
    let ca = std::env::var("TRIAL_CA").ok().and_then(|p| std::fs::read(p).ok()).map(CertificateDer::from);
    CaTlsConfig::embedded().with_extra_roots(ca)
}

pub fn by_system() -> bool { BY_SYSTEM.load(Relaxed) }
||||||| 45b859b2
/// Whether the last relay whose certificate was good had it from an issuer that only this computer's system knows.
static BY_SYSTEM: AtomicBool = AtomicBool::new(false);

pub fn by_system() -> bool { BY_SYSTEM.load(Relaxed) }
=======
/// Whether a relay has shown a certificate, since this program started, whose issuer only this computer's system knows.
static EVER: LazyLock<Arc<AtomicBool>> = LazyLock::new(Default::default);
>>>>>>> next-059

/// The built-in list, then, with `system`, the computer's own.
<<<<<<< HEAD
pub fn config(system: bool) -> CaTlsConfig {
    if !system { return embedded(); }
    CaTlsConfig::custom_server_cert_verifier(Arc::new(|provider| {
        let own = embedded().server_cert_verifier(provider.clone())?;
||||||| 45b859b2
pub fn config(system: bool) -> CaTlsConfig {
    if !system { return CaTlsConfig::embedded(); }
    CaTlsConfig::custom_server_cert_verifier(Arc::new(|provider| {
        let own = CaTlsConfig::embedded().server_cert_verifier(provider.clone())?;
=======
pub fn config(system: bool) -> CaTlsConfig { if system { noting(EVER.clone()) } else { CaTlsConfig::embedded() } }

/// Whether this network opens the connection to `relay` now. Seen on a connection made for this alone, the way the node goes
/// (`proxy`): the node's own handshakes don't tell, as a company may open the one over TCP and let the one over UDP through, and a
/// laptop may have come home since. A computer whose system was never needed for a relay makes no such connection.
pub async fn opens(endpoint: &Endpoint, relay: RelayUrl, proxy: Option<url::Url>) -> bool {
    if !EVER.load(Relaxed) { return false; }
    let seen = Arc::<AtomicBool>::default();
    let (Ok(dns), Ok(tls)) = (endpoint.dns_resolver(), noting(seen.clone()).client_config(crate::net::crypto_provider())) else { return false };
    let mut b = iroh_relay::client::ClientBuilder::new(relay, SecretKey::generate(), dns.clone()).tls_client_config(tls);
    if let Some(p) = proxy { b = b.proxy_url(p); }
    let _ = tokio::time::timeout(Duration::from_secs(5), b.connect()).await;
    seen.load(Relaxed)
}

/// Both lists; `seen` is set when the system's was needed.
fn noting(seen: Arc<AtomicBool>) -> CaTlsConfig {
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        let own = CaTlsConfig::embedded().server_cert_verifier(provider.clone())?;
>>>>>>> next-059
        Ok(match CaTlsConfig::system().server_cert_verifier(provider) {
            Ok(system) => Arc::new(Either { own, system, seen: seen.clone() }),
            Err(e) => { tracing::info!("the certificates of this computer's system can't be read, so relays need one that is built in: {e:#}"); own }
        })
    }))
}

#[derive(Debug)]
struct Either {
    own: Arc<dyn ServerCertVerifier>,
    system: Arc<dyn ServerCertVerifier>,
    seen: Arc<AtomicBool>,
}

impl ServerCertVerifier for Either {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, more: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime)
                          -> Result<ServerCertVerified, Error> {
        let refused = match self.own.verify_server_cert(cert, more, name, ocsp, now) {
            Ok(good) => return Ok(good),
            Err(e) => e,
        };
        // Only an issuer nobody here knows. What is wrong with the certificate itself stays wrong.
        if !matches!(refused, Error::InvalidCertificate(CertificateError::UnknownIssuer)) { return Err(refused); }
        let good = self.system.verify_server_cert(cert, more, name, ocsp, now).map_err(|_| refused)?;
        if !self.seen.swap(true, Relaxed) {
            tracing::warn!("this network opens the connection to the relay: its certificate is from an issuer that only this computer's system \
                            knows. It sees which computers talk, not what they write (\"system_certificates\": false refuses this)");
        }
        Ok(good)
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.own.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.own.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { self.own.supported_verify_schemes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says the same of every certificate, and counts how often it was asked.
    #[derive(Debug)]
    struct Says(Option<CertificateError>, std::sync::atomic::AtomicUsize);

    impl ServerCertVerifier for Says {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
            self.1.fetch_add(1, Relaxed);
            self.0.clone().map_or_else(|| Ok(ServerCertVerified::assertion()), |e| Err(Error::InvalidCertificate(e)))
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { unreachable!() }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> { unreachable!() }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> { vec![] }
    }

    /// The system is asked only about an issuer that isn't built in, and its no is a no.
    #[test]
    fn the_system_is_asked_about_unknown_issuers_alone() {
        let says = |e| Arc::new(Says(e, Default::default()));
        let ask = |own: Option<CertificateError>, system: Option<CertificateError>| {
            let (own, system) = (says(own), says(system));
            let both = Either { own, system: system.clone(), seen: Default::default() };
            let r = both.verify_server_cert(&CertificateDer::from(vec![0]), &[], &ServerName::try_from("relay.example").unwrap(), &[], UnixTime::now());
            (r.map(|_| ()).map_err(|e| e.to_string()), system.1.load(Relaxed), both.seen.load(Relaxed))
        };
        let no = |e| Err(Error::InvalidCertificate(e).to_string());
        assert_eq!(ask(Some(CertificateError::UnknownIssuer), None), (Ok(()), 1, true));
        assert_eq!(ask(None, Some(CertificateError::Revoked)), (Ok(()), 0, false), "built in: the system isn't asked");
        assert_eq!(ask(Some(CertificateError::UnknownIssuer), Some(CertificateError::Revoked)), (no(CertificateError::UnknownIssuer), 1, false));
        for e in [CertificateError::Expired, CertificateError::NotValidForName, CertificateError::BadSignature, CertificateError::Revoked] {
            assert_eq!(ask(Some(e.clone()), None), (no(e), 0, false));
        }
        config(true).server_cert_verifier(crate::net::crypto_provider()).expect("with the system's");
        config(false).server_cert_verifier(crate::net::crypto_provider()).expect("without");
    }
}
