//! The byte stream under an RTSP session: TCP for `rtsp://`, and TLS over
//! TCP for `rtsps://`. The session above it is the same for both.

use std::io;
use std::sync::Arc;

use maek_proto::url::{Scheme, StreamUrl};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::{CONNECT_TIMEOUT, End, Unreachable, within};

/// How `rtsps://` sessions check the server's certificate: against trusted
/// roots, or, for a stream with verification off, not at all.
#[derive(Clone)]
pub struct Tls {
    verified: TlsConnector,
    unverified: TlsConnector,
}

impl Tls {
    /// Trusts what the operating system trusts, read once. `SSL_CERT_FILE`
    /// and `SSL_CERT_DIR` replace the system store when set.
    pub fn system() -> Self {
        let mut roots = RootCertStore::empty();
        // A root that cannot be read shows later as `certificate not trusted`.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        Self::trusting(roots)
    }

    pub(in crate::collect) fn trusting(roots: RootCertStore) -> Self {
        let provider = Arc::new(ring::default_provider());
        let config = || {
            ClientConfig::builder_with_provider(Arc::clone(&provider))
                .with_safe_default_protocol_versions()
                .expect("ring supports TLS 1.2 and 1.3")
        };
        let verified = config().with_root_certificates(roots).with_no_client_auth();
        let unverified = config()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(Arc::clone(&provider))))
            .with_no_client_auth();
        Self {
            verified: TlsConnector::from(Arc::new(verified)),
            unverified: TlsConnector::from(Arc::new(unverified)),
        }
    }
}

pub(super) enum Link {
    Tcp(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Link {
    /// Connects to the URL's host, and for `rtsps://` completes a TLS
    /// handshake. It never falls back to plain RTSP.
    pub(super) async fn open(url: &StreamUrl, verify: bool, tls: &Tls) -> Result<Self, End> {
        let tcp = within(
            CONNECT_TIMEOUT,
            TcpStream::connect((url.host.as_str(), url.port)),
        )
        .await?
        .map_err(|_| Unreachable::ConnectFailed)?;
        if url.scheme != Scheme::Rtsps {
            return Ok(Self::Tcp(tcp));
        }
        let server = ServerName::try_from(url.host.clone()).map_err(|_| Unreachable::BadUrl)?;
        let connector = if verify {
            &tls.verified
        } else {
            &tls.unverified
        };
        // A plain RTSP server waits for a request and never answers the
        // TLS hello, so a handshake that runs out of time failed too.
        match timeout(CONNECT_TIMEOUT, connector.connect(server, tcp)).await {
            Ok(Ok(stream)) => Ok(Self::Tls(Box::new(stream))),
            Ok(Err(error)) => Err(refusal(&error).into()),
            Err(_) => Err(Unreachable::TlsHandshakeFailed.into()),
        }
    }

    pub(super) fn tcp(&self) -> &TcpStream {
        match self {
            Self::Tcp(stream) => stream,
            Self::Tls(stream) => stream.get_ref().0,
        }
    }

    /// Cancel-safe, as both streams keep what they have read.
    pub(super) async fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.read(buffer).await,
            Self::Tls(stream) => stream.read(buffer).await,
        }
    }

    pub(super) async fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.write_all(bytes).await,
            // rustls can keep encrypted bytes back until they are flushed.
            Self::Tls(stream) => {
                stream.write_all(bytes).await?;
                stream.flush().await
            }
        }
    }
}

/// Why a TLS handshake that got an answer failed.
fn refusal(error: &io::Error) -> Unreachable {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(_)) => Unreachable::CertificateNotTrusted,
        _ => Unreachable::TlsHandshakeFailed,
    }
}

/// Accepts whatever certificate the server presents, and still checks that
/// the server holds the key of that certificate.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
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
        verify_tls12_signature(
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
        verify_tls13_signature(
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
