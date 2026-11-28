//! What a stream is and what a collector can say about it.

use std::fmt;
use std::str::FromStr;

/// Stable identity of a stream: its URL with any credentials removed.
///
/// Derived from the URL rather than from list position, so stored history
/// still points at the same stream after a restart or a reordered config, and
/// so the id is safe to log.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StreamId(String);

impl StreamId {
    pub fn from_url(url: &str) -> Self {
        Self(maek_proto::url::redact(url))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StreamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How an RTSP session receives its media.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RtspTransport {
    /// Interleaved on the RTSP connection. TCP retransmits, so only what the
    /// server dropped before sending shows as loss.
    #[default]
    Tcp,
    /// Datagrams to a local port pair, so loss on the network shows.
    Udp,
}

impl FromStr for RtspTransport {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "tcp" => Ok(Self::Tcp),
            "udp" => Ok(Self::Udp),
            _ => Err("RTSP transport must be tcp or udp"),
        }
    }
}

/// A stream the user asked to monitor.
#[derive(Debug, Clone)]
pub struct StreamSpec {
    pub id: StreamId,
    pub name: String,
    /// Full URL, possibly with credentials. Never log this; log `id`.
    pub url: String,
    /// Used only by `rtsp://` and `rtsps://` streams.
    pub transport: RtspTransport,
    /// Used only by `rtsps://` streams. Without it, maek accepts any
    /// certificate the server presents.
    pub tls_verify: bool,
}

impl StreamSpec {
    /// A stream named after its credential-free URL.
    pub fn from_url(url: impl Into<String>) -> Self {
        let url = url.into();
        let id = StreamId::from_url(&url);
        Self {
            name: id.to_string(),
            id,
            url,
            transport: RtspTransport::default(),
            tls_verify: true,
        }
    }

    pub fn new(name: impl Into<String>, url: impl Into<String>) -> Self {
        let url = url.into();
        Self {
            id: StreamId::from_url(&url),
            name: name.into(),
            url,
            transport: RtspTransport::default(),
            tls_verify: true,
        }
    }
}

/// Numbers measured from real packets over one collection window.
///
/// A field is `None` when the collector could not measure it, never a
/// placeholder value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub bitrate_kbps: f64,
    pub loss_pct: f64,
    pub jitter_ms: f64,
    pub fps: Option<f64>,
    pub setup_latency_ms: Option<f64>,
    pub packets_received: u64,
    pub packets_lost: u64,
}

/// Why a stream answered but produced no [`Sample`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmeasured {
    AuthRequired,
    AuthRejected,
    NoMediaTrack,
    SetupRefused,
    NoPackets,
    /// A capture has not shown the stream's media: its session began before
    /// the capture and has not named its URL since, or its SETUP was missed.
    NotSeen,
    /// The capture itself lost packets in the window, so loss on the wire
    /// cannot be told from loss in the capture.
    CaptureDropped,
    /// An `rtsps://` stream, which a capture cannot read.
    Encrypted,
    /// The kernel dropped datagrams at maek's own socket in the window,
    /// because its receive buffer was full, so loss on the network cannot be
    /// told from maek's own.
    ReceiverDropped,
}

impl fmt::Display for Unmeasured {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AuthRequired => "credentials required",
            Self::AuthRejected => "credentials rejected",
            Self::NoMediaTrack => "no media track",
            Self::SetupRefused => "setup refused",
            Self::NoPackets => "no packets",
            Self::NotSeen => "not seen on the wire",
            Self::CaptureDropped => "capture dropped packets",
            Self::Encrypted => "encrypted",
            Self::ReceiverDropped => "receiver dropped packets",
        })
    }
}

/// Why a stream could not be reached at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreachable {
    BadUrl,
    ConnectFailed,
    /// The local address of an `rtp://` stream, or a UDP port pair for an
    /// RTSP session, could not be listened on.
    BindFailed,
    Timeout,
    /// The peer answered with something that is not RTSP.
    BadResponse,
    ServerError(u16),
    /// No TLS session came up: the peer does not speak TLS, or shares no
    /// protocol version with maek.
    TlsHandshakeFailed,
    /// The server's certificate has an unknown issuer, has expired, or names
    /// another host.
    CertificateNotTrusted,
}

impl fmt::Display for Unreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadUrl => f.write_str("bad URL"),
            Self::ConnectFailed => f.write_str("connection failed"),
            Self::BindFailed => f.write_str("cannot listen on address"),
            Self::Timeout => f.write_str("timed out"),
            Self::BadResponse => f.write_str("not an RTSP server"),
            Self::ServerError(status) => write!(f, "server answered {status}"),
            Self::TlsHandshakeFailed => f.write_str("TLS handshake failed"),
            Self::CertificateNotTrusted => f.write_str("certificate not trusted"),
        }
    }
}

/// The result of one collection attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Observation {
    Measured(Sample),
    Unmeasured(Unmeasured),
    Unreachable(Unreachable),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_id_drops_credentials() {
        let id = StreamId::from_url("rtsp://admin:p@ss@10.0.0.5:554/live/main");
        assert_eq!(id.as_str(), "rtsp://10.0.0.5:554/live/main");
    }

    #[test]
    fn stream_id_keeps_url_without_credentials() {
        let id = StreamId::from_url("rtp://239.1.1.1:5004");
        assert_eq!(id.as_str(), "rtp://239.1.1.1:5004");
    }

    #[test]
    fn stream_id_ignores_at_sign_in_path() {
        let id = StreamId::from_url("rtsp://cam.local/user@home");
        assert_eq!(id.as_str(), "rtsp://cam.local/user@home");
    }

    #[test]
    fn stream_id_drops_credentials_from_malformed_urls() {
        for (url, id) in [
            ("admin:secret@cam/live", "***@cam/live"),
            ("rtsp://admin:pa/ss@cam/live", "rtsp://cam/live"),
        ] {
            assert_eq!(StreamId::from_url(url).as_str(), id, "{url}");
        }
    }
}
