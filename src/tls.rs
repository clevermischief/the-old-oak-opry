//! Native TLS uses the system crypto provider. Never fall back to a clear listener.
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::sign::CertifiedKey;
#[cfg(windows)]
use rustls_cng_crypto::default_provider;
#[cfg(unix)]
use rustls_openssl::default_provider;
use tokio::task::JoinSet;
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use x509_cert::{Certificate, der::Decode};

use crate::config::Transport;
use crate::net::{Guarded, Peer, StallGuard};

pub(crate) struct Protection {
    acceptor: TlsAcceptor,
    pub proxy: bool,
}

pub(crate) fn prepare(mode: &Transport) -> Result<Option<Protection>, String> {
    let Transport::Tls { cert, key, proxy } = mode else { return Ok(None) };
    let bad_cert = || "Cannot read the TLS certificate chain. Check the PEM file and its dates.".to_owned();
    let chain = CertificateDer::pem_file_iter(cert).map_err(|_| bad_cert())?.collect::<Result<Vec<_>, _>>().map_err(|_| bad_cert())?;
    let now = SystemTime::now();
    for der in &chain {
        let cert = Certificate::from_der(der).map_err(|_| bad_cert())?;
        let validity = cert.tbs_certificate().validity();
        if now < validity.not_before.to_system_time() || now > validity.not_after.to_system_time() {
            return Err(bad_cert());
        }
    }
    let key = PrivateKeyDer::from_pem_file(key).map_err(|_| "Cannot read the TLS private key PEM file.")?;
    let provider = Arc::new(default_provider());
    let mismatch = "Check that the TLS private key is supported and matches the first certificate.";
    let pair = CertifiedKey::from_der(chain, key, &provider).map_err(|_| mismatch)?;
    // Some system signers cannot export a public key for rustls to compare. Require a
    // successful signature check on every platform, including those signers.
    if !matches_leaf(&pair, &provider) {
        return Err(mismatch.into());
    }
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| "No supported TLS protocol.")?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(pair)));
    config.max_early_data_size = 0;
    Ok(Some(Protection { acceptor: TlsAcceptor::from(Arc::new(config)), proxy: *proxy }))
}

fn matches_leaf(pair: &CertifiedKey, provider: &rustls::crypto::CryptoProvider) -> bool {
    let Ok(der) = pair.end_entity_cert() else { return false };
    let Ok(leaf) = webpki::EndEntityCert::try_from(der) else { return false };
    let algorithms = provider.signature_verification_algorithms;
    let Some(signer) = pair.key.choose_scheme(&algorithms.supported_schemes()) else { return false };
    let message = b"Opry startup certificate check";
    let Ok(signature) = signer.sign(message) else { return false };
    algorithms
        .mapping
        .iter()
        .any(|(scheme, verifiers)| *scheme == signer.scheme() && verifiers.iter().any(|alg| leaf.verify_signature(*alg, message, &signature).is_ok()))
}

type Connection = (TlsStream<StallGuard>, SocketAddr);

pub(crate) struct Secure {
    inner: Guarded,
    acceptor: TlsAcceptor,
    pending: JoinSet<Option<Connection>>,
}

impl Secure {
    pub fn new(inner: Guarded, protection: Protection) -> Self {
        Self { inner, acceptor: protection.acceptor, pending: JoinSet::new() }
    }
}

impl Listener for Secure {
    type Io = TlsStream<StallGuard>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> Connection {
        // Dropping the listener cancels outstanding handshakes. The write guard
        // remains below TLS, so it measures actual socket progress.
        loop {
            tokio::select! {
                result = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Some(Ok(Some(connection))) = result {
                        return connection;
                    }
                }
                (stream, peer) = self.inner.accept(), if self.pending.len() < 32 => {
                    let acceptor = self.acceptor.clone();
                    self.pending.spawn(async move {
                        let socket = tokio::time::timeout(Duration::from_secs(5), acceptor.accept(stream)).await.ok()?.ok()?;
                        Some((socket, peer))
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

impl Connected<IncomingStream<'_, Secure>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Secure>) -> Self {
        Self(*stream.remote_addr())
    }
}
