//! TLS, and the trust anchors it verifies against (ADR 012, ADR 016).
//!
//! # Fail closed
//!
//! There is no way to disable verification from this module. No
//! `danger_accept_invalid_certs`, no flag, no environment variable. A TLS
//! failure is [`FetchError::Tls`] and the request does not proceed —
//! invariant 8, in the place it matters most.
//!
//! The single exception is a test-only trust anchor for the local server the
//! Phase 3 gate fetches from, and it is behind `#[cfg(feature = "testing")]`
//! so §14.4's release-artifact scan can prove it is absent from a shipping
//! binary. A flag being off is not evidence; absence of the symbol is.
//!
//! # Where the anchors come from
//!
//! ADR 012: the platform store is the source of trust and the bundled store is
//! the floor. Reading the Windows store is unsafe FFI, so it lives in
//! `px-sandbox` (ADR 008) and this crate receives DER blobs — `px-net` stays
//! `forbid(unsafe_code)` and never names an OS type.
//!
//! The two stores are never merged. [`AnchorSource`] says which was used, and
//! a caller that ignores it cannot tell a machine trusting its enterprise
//! roots from one that quietly fell back.

use std::io::{Read, Write};
use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, OtherError,
    RootCertStore, SignatureScheme, StreamOwned,
};

use crate::fetch::FetchError;

/// Which store the anchors actually came from.
///
/// Returned rather than logged, because ADR 012's verification criterion is
/// that a fallback to the bundled floor must never be silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorSource {
    /// The operating system's store — ADR 012's intended source.
    Platform,
    /// The bundled Mozilla store, because the platform store was unavailable.
    BundledFloor,
}

/// Build the trust anchors, reporting where they came from.
///
/// ADR 012: the platform store is the source of trust and the bundled store is
/// the floor. The two are **never merged** — a union would silently restore a
/// root an administrator removed, turning a deliberate distrust decision into
/// a no-op, and whoever administers the machine outranks whatever we shipped.
///
/// The source is returned rather than logged because ADR 012's verification
/// criterion is that a fallback must never be silent. A caller that ignores it
/// cannot tell a machine trusting its enterprise roots from one that quietly
/// fell back to Mozilla's list.
pub fn root_store() -> (RootCertStore, AnchorSource) {
    match px_sandbox::roots::platform_roots() {
        Ok(anchors) => {
            let mut store = RootCertStore::empty();
            let mut added = 0usize;
            for der in anchors {
                // A platform store can hold certificates rustls will not
                // accept as anchors — expired ones, ones with unparseable
                // extensions. Skipping them individually is right; falling
                // back wholesale because one was odd would not be.
                if store
                    .add(rustls::pki_types::CertificateDer::from(der))
                    .is_ok()
                {
                    added = added.saturating_add(1);
                }
            }
            if added > 0 {
                return (store, AnchorSource::Platform);
            }
            // Every anchor was rejected. That is a broken store rather than an
            // empty one, and it falls through to the floor below.
            bundled_floor()
        }
        Err(_) => bundled_floor(),
    }
}

fn bundled_floor() -> (RootCertStore, AnchorSource) {
    let mut store = RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    (store, AnchorSource::BundledFloor)
}

/// The client configuration: TLS 1.2 and 1.3, ALPN offering HTTP/1.1. See
/// [`offering_many`] for the other.
pub fn client_config() -> Result<Arc<ClientConfig>, FetchError> {
    let (roots, _source) = root_store();
    Ok(config_for(roots))
}

/// As [`client_config`], for these anchors.
pub fn config_for(roots: RootCertStore) -> Arc<ClientConfig> {
    let builder = ClientConfig::builder();
    let roots = Arc::new(roots);
    let provider = Arc::clone(builder.crypto_provider());
    // It is built of anything but no anchors at all, and then nobody is known.
    let own = WebPkiServerVerifier::builder_with_provider(Arc::clone(&roots), provider).build();
    let mut config = match own {
        Ok(own) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Shows(own)))
            .with_no_client_auth(),
        Err(_) => builder.with_root_certificates(roots).with_no_client_auth(),
    };

    // Whoever can speak HTTP/2 asks for it: see `offering_many`.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    // One configuration serves every partition, and a ticket is filed by host.
    // See `crate::transport`.
    config.resumption = rustls::client::Resumption::disabled();
    Arc::new(config)
}

/// What a server hears of that nobody here knows it.
pub(crate) const UNKNOWN: &str = "invalid peer certificate: UnknownIssuer";

/// The verifier of rustls, with every answer as it is but one: when it does not know who says
/// who the server is, the certificates are in the error, so that the computer can be asked
/// (ADR 030). Nothing in here accepts anything.
#[derive(Debug)]
struct Shows(Arc<WebPkiServerVerifier>);

/// The certificates of a server that nobody here knows, its own first.
#[derive(Debug)]
struct Unknown(Vec<Vec<u8>>);

impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UnknownIssuer")
    }
}

impl std::error::Error for Unknown {}

/// Those that are in this error, if it is that one.
pub(crate) fn unknown(error: &Error) -> Option<Vec<Vec<u8>>> {
    let Error::InvalidCertificate(CertificateError::Other(OtherError(why))) = error else {
        return None;
    };
    Some(why.downcast_ref::<Unknown>()?.0.clone())
}

impl ServerCertVerifier for Shows {
    fn verify_server_cert(
        &self,
        server: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let answer = self.0.verify_server_cert(server, others, name, ocsp, now);
        answer.map_err(|e| match e {
            Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
                let all = std::iter::once(server).chain(others);
                let all = Unknown(all.map(|c| c.to_vec()).collect());
                Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(all))))
            }
            e => e,
        })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls12_signature(message, cert, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls13_signature(message, cert, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

/// The same, that offers HTTP/2 first (ADR 088). What the server picks is what is spoken.
#[must_use]
pub fn offering_many(config: &ClientConfig) -> Arc<ClientConfig> {
    let mut config = config.clone();
    config.alpn_protocols.insert(0, H2.to_vec());
    Arc::new(config)
}

/// HTTP/2, by the name that TLS has for it.
pub const H2: &[u8] = b"h2";

/// Open a TLS session to `host` over an established stream.
pub fn connect<S: Read + Write>(
    host: &str,
    stream: S,
) -> Result<StreamOwned<ClientConnection, S>, FetchError> {
    connect_with(host, stream, client_config()?)
}

/// Open a TLS session with a caller-supplied configuration.
///
/// Split out so a caller can build the configuration once rather than parsing
/// the root store per request, and so the tests can supply one trusting the
/// local test CA without this module gaining a way to weaken verification.
/// Note what it still cannot do: there is no argument here that disables
/// checking, because there is no such setting anywhere in this crate.
pub fn connect_with<S: Read + Write>(
    host: &str,
    stream: S,
    config: Arc<ClientConfig>,
) -> Result<StreamOwned<ClientConnection, S>, FetchError> {
    Ok(StreamOwned::new(session(host, config)?, stream))
}

/// A TLS session with `host` that has yet to begin.
pub fn session(host: &str, config: Arc<ClientConfig>) -> Result<ClientConnection, FetchError> {
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|_| FetchError::Tls(format!("{host} is not a valid server name")))?;
    ClientConnection::new(config, server_name).map_err(|error| FetchError::Tls(error.to_string()))
}

/// A client configuration that additionally trusts one test certificate.
///
/// §14.4: test-only capabilities live behind this feature and are scanned for
/// in release artifacts. `cargo xtask network` runs that scan, for the same
/// reason `cargo xtask sandbox` scans for the sandbox override — a trust anchor
/// that reached a shipping binary would be a universal man-in-the-middle.
#[cfg(feature = "testing")]
pub fn client_config_trusting(extra_root_der: &[u8]) -> Result<Arc<ClientConfig>, FetchError> {
    use rustls::pki_types::CertificateDer;

    let (mut roots, _source) = root_store();
    roots
        .add(CertificateDer::from(extra_root_der.to_vec()))
        .map_err(|error| FetchError::Tls(format!("test anchor rejected: {error}")))?;

    let mut config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}
