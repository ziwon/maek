//! Active RTSP collector for `rtsp://` and `rtsps://`.
//!
//! Holds one RTSP session open for as long as it works: DESCRIBE, SETUP of
//! one track, PLAY, then one observation per interval from the RTP packets
//! that arrive, interleaved or over UDP as the stream's transport says.
//!
//! Over TCP the transport itself retransmits, so the loss measured is what
//! the server dropped before sending. Over UDP it includes what the network
//! lost.

mod delivery;
mod link;

use std::convert::Infallible;
use std::hash::{BuildHasher as _, RandomState};
use std::num::NonZeroU32;
use std::sync::mpsc::Sender;
use std::time::Duration;

use maek_proto::auth::{Challenge, ClientNonce};
use maek_proto::rtsp::{Decoder, Frame, Method, Request, Response};
use maek_proto::sdp::{MediaKind, SessionDescription, resolve_control};
use maek_proto::url::{Credentials, StreamUrl};
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use super::End;
use super::track::Track;
use crate::model::{Observation, StreamId, StreamSpec, Unmeasured, Unreachable};
use delivery::Delivery;
use link::Link;
pub use link::Tls;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// RFC 2326 §12.37 default when the server names no session timeout.
const DEFAULT_SESSION_TIMEOUT_SECS: u32 = 60;
/// A playing session that stays silent this long is torn down and retried.
const MIN_STALL_LIMIT: Duration = Duration::from_secs(10);
const DEFAULT_VIDEO_CLOCK: NonZeroU32 = NonZeroU32::new(90_000).unwrap();
const USER_AGENT: &str = concat!("maek/", env!("CARGO_PKG_VERSION"));

async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Result<T, End> {
    timeout(limit, future)
        .await
        .map_err(|_| Unreachable::Timeout.into())
}

pub(super) async fn session(
    spec: &StreamSpec,
    url: &StreamUrl,
    interval: Duration,
    tls: &Tls,
    observations: &Sender<(StreamId, Observation)>,
) -> Result<Infallible, End> {
    let request_uri = url.request_uri();

    let started = Instant::now();
    let link = Link::open(url, spec.tls_verify, tls).await?;
    let mut connection = Connection::new(link);

    let accept_sdp = [("Accept", "application/sdp")];
    let mut describe = connection
        .request(Method::Describe, request_uri, &accept_sdp)
        .await?;
    if describe.status == 401 {
        let challenge = Challenge::strongest(describe.headers("WWW-Authenticate"))
            .ok_or(Unmeasured::AuthRequired)?;
        let credentials = url.credentials.clone().ok_or(Unmeasured::AuthRequired)?;
        connection.auth = Some(Auth::new(challenge, credentials));
        describe = connection
            .request(Method::Describe, request_uri, &accept_sdp)
            .await?;
        if describe.status == 401 {
            return Err(Unmeasured::AuthRejected.into());
        }
    }
    if !describe.is_success() {
        return Err(Unreachable::ServerError(describe.status).into());
    }

    let description = SessionDescription::parse(&String::from_utf8_lossy(&describe.body));
    let media = description
        .media
        .iter()
        .find(|media| media.kind == MediaKind::Video)
        .or(description.media.first())
        .ok_or(Unmeasured::NoMediaTrack)?;
    let base = describe
        .header("Content-Base")
        .or(describe.header("Content-Location"))
        .unwrap_or(request_uri);
    let track_uri = resolve_control(base, media.control.as_deref().unwrap_or_default());
    let play_uri = resolve_control(base, description.control.as_deref().unwrap_or_default());

    let (setup, mut delivery) =
        Delivery::setup(&mut connection, &track_uri, spec.transport).await?;
    let session = setup.session().ok_or(Unmeasured::SetupRefused)?;
    let session_id = session.id.to_owned();
    let session_timeout = session.timeout_secs.unwrap_or(DEFAULT_SESSION_TIMEOUT_SECS);

    let play = connection
        .request(
            Method::Play,
            &play_uri,
            &[("Session", &session_id), ("Range", "npt=0.000-")],
        )
        .await?;
    if !play.is_success() {
        return Err(Unmeasured::SetupRefused.into());
    }
    let setup_latency_ms = started.elapsed().as_secs_f64() * 1000.0;

    let mut track = Track::new(
        media
            .clock_rate
            .and_then(NonZeroU32::new)
            .unwrap_or(DEFAULT_VIDEO_CLOCK),
        media.kind == MediaKind::Video,
    );
    let stall_limit = MIN_STALL_LIMIT.max(interval * 3);
    let playing_since = Instant::now();
    let mut window_start = playing_since;
    let mut last_heard = playing_since;
    let mut report = interval_at(playing_since + interval, interval);
    report.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Half the timeout leaves room for one lost keepalive.
    let keepalive_period = Duration::from_secs(u64::from(session_timeout / 2).max(1));
    let mut keepalive = interval_at(playing_since + keepalive_period, keepalive_period);

    loop {
        tokio::select! {
            received = delivery.receive(&mut connection, &mut track, playing_since) => received?,
            now = report.tick() => {
                let sample = track.sample(now - window_start, Some(setup_latency_ms));
                let observation = match (delivery.dropped(), sample) {
                    (true, _) => {
                        last_heard = now;
                        Observation::Unmeasured(Unmeasured::ReceiverDropped)
                    }
                    (false, Some(sample)) => {
                        last_heard = now;
                        Observation::Measured(sample)
                    }
                    (false, None) if now - last_heard >= stall_limit => {
                        return Err(Unmeasured::NoPackets.into());
                    }
                    (false, None) => Observation::Unmeasured(Unmeasured::NoPackets),
                };
                window_start = now;
                observations
                    .send((spec.id.clone(), observation))
                    .map_err(|_| End::Stopped)?;
            }
            _ = keepalive.tick() => {
                connection
                    .send(Method::Options, &play_uri, &[("Session", &session_id)])
                    .await?;
            }
        }
    }
}

struct Auth {
    challenge: Challenge,
    credentials: Credentials,
    client_nonce: String,
    uses: u32,
}

impl Auth {
    fn new(challenge: Challenge, credentials: Credentials) -> Self {
        // `RandomState` is seeded from OS randomness, which is all a client
        // nonce needs.
        let random = RandomState::new().hash_one(0);
        Self {
            challenge,
            credentials,
            client_nonce: format!("{random:016x}"),
            uses: 0,
        }
    }
}

struct Connection {
    link: Link,
    decoder: Decoder,
    cseq: u32,
    auth: Option<Auth>,
}

impl Connection {
    fn new(link: Link) -> Self {
        Self {
            link,
            decoder: Decoder::new(),
            cseq: 0,
            auth: None,
        }
    }

    /// Sends a request and returns its CSeq.
    async fn send(
        &mut self,
        method: Method,
        uri: &str,
        headers: &[(&'static str, &str)],
    ) -> Result<u32, End> {
        self.cseq += 1;
        let mut request = Request::new(method, uri, self.cseq).header("User-Agent", USER_AGENT);
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        if let Some(auth) = &mut self.auth {
            auth.uses += 1;
            let client_nonce = ClientNonce {
                value: &auth.client_nonce,
                count: auth.uses,
            };
            request = request.header(
                "Authorization",
                auth.challenge
                    .authorization(&auth.credentials, method.as_str(), uri, client_nonce),
            );
        }
        self.link
            .write_all(request.encode().as_bytes())
            .await
            .map_err(|_| Unreachable::ConnectFailed)?;
        Ok(self.cseq)
    }

    /// Cancel-safe: bytes already read stay in the decoder.
    async fn read_frame(&mut self) -> Result<Frame, End> {
        let mut chunk = [0; 16 * 1024];
        loop {
            if let Some(frame) = self
                .decoder
                .next_frame()
                .map_err(|_| Unreachable::BadResponse)?
            {
                return Ok(frame);
            }
            match self.link.read(&mut chunk).await {
                Ok(read) if read > 0 => self.decoder.push(&chunk[..read]),
                _ => return Err(Unreachable::ConnectFailed.into()),
            }
        }
    }

    /// Sends a request and waits for its response, skipping interleaved data
    /// and responses to earlier requests.
    async fn request(
        &mut self,
        method: Method,
        uri: &str,
        headers: &[(&'static str, &str)],
    ) -> Result<Response, End> {
        let exchange = async {
            let cseq = self.send(method, uri, headers).await?;
            loop {
                if let Frame::Response(response) = self.read_frame().await?
                    && response.cseq().is_none_or(|answered| answered == cseq)
                {
                    return Ok(response);
                }
            }
        };
        within(REQUEST_TIMEOUT, exchange).await?
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use maek_proto::rtsp::Transport;
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::{RootCertStore, ServerConfig};
    use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
    use tokio::net::{TcpListener, UdpSocket};
    use tokio::time::sleep;
    use tokio_rustls::TlsAcceptor;

    use super::super::testing::*;
    use super::*;
    use crate::model::RtspTransport;

    #[derive(Clone, Copy)]
    enum Camera {
        Open,
        /// Takes UDP, then sends sequence numbers 5, 6 and 8 from its RTP
        /// port, and datagrams that are not the session's RTP: on Linux one
        /// from another address, one to the RTCP port, and, when SETUP named
        /// `server_port`, one from another port.
        Udp {
            server_port: bool,
        },
        /// Takes UDP, then hangs up after PLAY.
        UdpHangsUp,
        /// Takes UDP, then sends [`OVERFLOW`] packets back to back without
        /// yielding, then one every 2 ms.
        // Only the Linux-only drop-count test asks for this camera. A `cfg`
        // would have to split the SETUP arm's pattern as well.
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        UdpOverflow,
        /// Demands digest credentials for the user `admin`.
        Locked,
        /// Demands credentials and rejects whatever it is given.
        RejectsEveryone,
        NoMedia,
        RefusesSetup,
        NotRtsp,
    }

    /// Speaks just enough RTSP to stand in for a camera. After PLAY it sends
    /// a packet every 2 ms, skipping every tenth sequence number and marking
    /// every fifth packet as the end of a frame.
    async fn serve(mut socket: impl AsyncRead + AsyncWrite + Unpin, camera: Camera) {
        let mut inbox = Vec::new();
        let mut udp = None;
        loop {
            let head_end = loop {
                if let Some(end) = inbox.windows(4).position(|window| window == b"\r\n\r\n") {
                    break end + 4;
                }
                let mut chunk = [0; 1024];
                match socket.read(&mut chunk).await {
                    Ok(read) if read > 0 => inbox.extend_from_slice(&chunk[..read]),
                    _ => return,
                }
            };
            let head = String::from_utf8(inbox.drain(..head_end).collect()).unwrap();
            let method = head.split(' ').next().unwrap();
            let uri = head.split(' ').nth(1).unwrap();
            let cseq = head
                .lines()
                .find_map(|line| line.strip_prefix("CSeq: "))
                .unwrap();
            assert!(head.contains("User-Agent: maek/"), "{head}");
            let authorized = head.contains("Authorization: Digest username=\"admin\"");
            let reply = |status: &str, headers: &str, body: &str| {
                format!(
                    "RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };

            let response = match (method, camera) {
                (_, Camera::NotRtsp) => "HTTP/1.1 400 Bad Request\r\n\r\n".to_owned(),
                ("DESCRIBE", Camera::RejectsEveryone) => reply(
                    "401 Unauthorized",
                    "WWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\n",
                    "",
                ),
                ("DESCRIBE", Camera::Locked) if !authorized => reply(
                    "401 Unauthorized",
                    "WWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\n",
                    "",
                ),
                ("DESCRIBE", Camera::NoMedia) => reply("200 OK", "", "v=0\r\n"),
                ("DESCRIBE", _) => reply(
                    "200 OK",
                    &format!("Content-Base: {uri}/\r\n"),
                    "v=0\r\nm=audio 0 RTP/AVP 0\r\na=control:audio\r\n\
                     m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:video\r\n",
                ),
                ("SETUP", Camera::RefusesSetup) => reply("461 Unsupported Transport", "", ""),
                ("SETUP", Camera::Udp { .. } | Camera::UdpHangsUp | Camera::UdpOverflow) => {
                    assert!(uri.ends_with("/live/video"), "{uri}");
                    let offer = head
                        .lines()
                        .find_map(|line| line.strip_prefix("Transport: "))
                        .unwrap();
                    let (even, odd) = Transport::parse(offer).client_port.unwrap();
                    assert_eq!(offer, format!("RTP/AVP;unicast;client_port={even}-{odd}"));
                    assert_eq!((even % 2, odd), (0, even + 1));
                    let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                    let port = sender.local_addr().unwrap().port();
                    let server_port = match camera {
                        Camera::Udp { server_port: true } => {
                            format!(";server_port={port}-{}", port + 1)
                        }
                        _ => String::new(),
                    };
                    udp = Some((sender, even, odd));
                    reply(
                        "200 OK",
                        &format!(
                            "Session: 42\r\nTransport: RTP/AVP;unicast;client_port={even}-{odd}{server_port}\r\n"
                        ),
                        "",
                    )
                }
                ("SETUP", _) => {
                    assert!(uri.ends_with("/live/video"), "{uri}");
                    assert!(matches!(camera, Camera::Open) || authorized, "{head}");
                    reply(
                        "200 OK",
                        "Session: 42;timeout=60\r\nTransport: RTP/AVP/TCP;unicast;interleaved=4-5\r\n",
                        "",
                    )
                }
                ("PLAY", _) => {
                    assert!(head.contains("Session: 42\r\n"), "{head}");
                    reply("200 OK", "", "")
                }
                _ => reply("501 Not Implemented", "", ""),
            };
            if socket.write_all(response.as_bytes()).await.is_err() || socket.flush().await.is_err()
            {
                return;
            }

            if method == "PLAY" {
                if let Some((sender, even, odd)) = udp.take() {
                    let client = ("127.0.0.1", even);
                    if let Camera::UdpOverflow = camera {
                        let burst = sender.into_std().unwrap();
                        burst.set_nonblocking(false).unwrap();
                        for sequence in 0..OVERFLOW {
                            burst.send_to(&full_rtp(sequence), client).unwrap();
                        }
                        burst.set_nonblocking(true).unwrap();
                        let sender = UdpSocket::from_std(burst).unwrap();
                        for sequence in OVERFLOW..u16::MAX {
                            let _ = sender.send_to(&full_rtp(sequence), client).await;
                            sleep(Duration::from_millis(2)).await;
                        }
                        return;
                    }
                    let Camera::Udp { server_port } = camera else {
                        return;
                    };
                    // Only Linux puts the whole of 127.0.0.0/8 on its
                    // loopback. macOS has 127.0.0.1 alone, so there the
                    // camera has no second address to send from.
                    #[cfg(target_os = "linux")]
                    {
                        let port = sender.local_addr().unwrap().port();
                        let elsewhere = UdpSocket::bind(("127.0.0.2", port)).await.unwrap();
                        elsewhere.send_to(&rtp(1, 7, true), client).await.unwrap();
                    }
                    if server_port {
                        let other_port = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                        other_port.send_to(&rtp(2, 7, true), client).await.unwrap();
                    }
                    sender
                        .send_to(&rtp(4, 7, true), ("127.0.0.1", odd))
                        .await
                        .unwrap();
                    for sequence in [5, 6, 8] {
                        sender
                            .send_to(&rtp(sequence, 7, true), client)
                            .await
                            .unwrap();
                    }
                    continue;
                }
                for sequence in (0..u16::MAX).filter(|sequence| sequence % 10 != 9) {
                    let packet = rtp(sequence, 7, sequence % 5 == 0);
                    let mut frame = vec![b'$', 4, 0, packet.len() as u8];
                    frame.extend_from_slice(&packet);
                    // A frame on the RTCP channel, which the probe must skip.
                    frame.extend_from_slice(b"$\x05\x00\x04junk");
                    if socket.write_all(&frame).await.is_err() || socket.flush().await.is_err() {
                        return;
                    }
                    sleep(Duration::from_millis(2)).await;
                }
            }
        }
    }

    /// Starts a fake camera and a collector pointed at it.
    async fn probe(camera: Camera, user_info: &str, transport: RtspTransport) -> Inbox {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, camera));
            }
        });
        let mut spec = StreamSpec::from_url(format!("rtsp://{user_info}127.0.0.1:{port}/live"));
        spec.transport = transport;
        let (sender, inbox) = std::sync::mpsc::channel();
        tokio::spawn(super::super::run(spec, INTERVAL, Tls::system(), sender));
        inbox
    }

    /// A certificate authority of the tests' own.
    struct Authority(CertifiedIssuer<'static, KeyPair>);

    impl Authority {
        fn new() -> Self {
            let mut params = CertificateParams::default();
            params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            Self(CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap())
        }

        fn root(&self) -> Tls {
            let mut roots = RootCertStore::empty();
            roots.add(self.0.der().clone()).unwrap();
            Tls::trusting(roots)
        }

        /// A server certificate for `params`, and its key.
        fn issue(&self, params: CertificateParams) -> Identity {
            let key = KeyPair::generate().unwrap();
            let certificate = params.signed_by(&key, &self.0).unwrap();
            Identity(certificate.der().clone(), key)
        }

        fn issue_for(&self, name: &str) -> Identity {
            self.issue(CertificateParams::new([name.to_owned()]).unwrap())
        }
    }

    struct Identity(CertificateDer<'static>, KeyPair);

    /// Serves `camera` over TLS with `identity`, and starts a collector for
    /// it that checks certificates against `tls` when `verify` is on.
    async fn probe_tls(
        camera: Camera,
        user_info: &str,
        Identity(certificate, key): Identity,
        tls: Tls,
        verify: bool,
    ) -> Inbox {
        let key = PrivateKeyDer::Pkcs8(key.serialize_der().into());
        let config =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![certificate], key)
                .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(stream) = acceptor.accept(socket).await {
                        serve(stream, camera).await;
                    }
                });
            }
        });
        let mut spec = StreamSpec::from_url(format!("rtsps://{user_info}127.0.0.1:{port}/live"));
        spec.tls_verify = verify;
        let (sender, inbox) = std::sync::mpsc::channel();
        tokio::spawn(super::super::run(spec, INTERVAL, tls, sender));
        inbox
    }

    fn assert_measures_the_fake_stream(observation: Observation) {
        let Observation::Measured(sample) = observation else {
            panic!("expected a measurement, got {observation:?}");
        };
        // Nine of every ten sequence numbers arrive.
        assert!((7.0..13.0).contains(&sample.loss_pct), "{sample:?}");
        assert!(sample.packets_lost > 0, "{sample:?}");
        // 112-byte packets at up to 450 per second.
        assert!((50.0..450.0).contains(&sample.bitrate_kbps), "{sample:?}");
        // One packet in five ends a frame.
        let fps = sample.fps.expect("video tracks report a frame rate");
        assert!((10.0..100.0).contains(&fps), "{sample:?}");
        assert!(
            sample.setup_latency_ms.is_some_and(|ms| ms > 0.0),
            "{sample:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn measures_an_open_stream_continuously() {
        let inbox = probe(Camera::Open, "", RtspTransport::Tcp).await;
        let (first, inbox) = next(inbox).await;
        assert_measures_the_fake_stream(first);
        let (second, _inbox) = next(inbox).await;
        assert_measures_the_fake_stream(second);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticates_with_credentials_from_the_url() {
        let inbox = probe(Camera::Locked, "admin:secret@", RtspTransport::Tcp).await;
        let (observation, _inbox) = next(inbox).await;
        assert_measures_the_fake_stream(observation);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_why_a_stream_cannot_be_measured() {
        let cases = [
            (Camera::Locked, "", Unmeasured::AuthRequired),
            (
                Camera::RejectsEveryone,
                "admin:wrong@",
                Unmeasured::AuthRejected,
            ),
            (Camera::NoMedia, "", Unmeasured::NoMediaTrack),
            (Camera::RefusesSetup, "", Unmeasured::SetupRefused),
        ];
        for (camera, user_info, reason) in cases {
            let inbox = probe(camera, user_info, RtspTransport::Tcp).await;
            let (observation, _inbox) = next(inbox).await;
            assert_eq!(observation, Observation::Unmeasured(reason));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_a_peer_that_is_not_an_rtsp_server() {
        let inbox = probe(Camera::NotRtsp, "", RtspTransport::Tcp).await;
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(
            observation,
            Observation::Unreachable(Unreachable::BadResponse)
        );
    }

    /// Off Linux the camera sends nothing from another address, so there the
    /// test leaves out that case and checks the rest.
    #[tokio::test(flavor = "multi_thread")]
    async fn over_udp_counts_only_the_servers_rtp() {
        for server_port in [true, false] {
            let inbox = probe(Camera::Udp { server_port }, "", RtspTransport::Udp).await;
            let (observation, inbox) = next(inbox).await;
            let Observation::Measured(sample) = observation else {
                panic!("expected a measurement, got {observation:?}");
            };
            // 5, 6 and 8 arrive, so 7 was lost.
            assert_eq!((sample.packets_received, sample.packets_lost), (3, 1));
            assert_eq!(sample.loss_pct, 25.0);
            assert_eq!(
                sample.bitrate_kbps,
                3.0 * 112.0 * 8.0 / 1000.0 / INTERVAL.as_secs_f64()
            );
            let (silent, _inbox) = next(inbox).await;
            assert_eq!(silent, Observation::Unmeasured(Unmeasured::NoPackets));
        }
    }

    /// This runtime has one thread, so the collector reads nothing while the
    /// camera sends its burst, and the burst overflows the collector's socket.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn over_udp_packets_this_host_dropped_are_not_loss() {
        let inbox = probe(Camera::UdpOverflow, "", RtspTransport::Udp).await;
        assert_drops_are_not_loss(&take(inbox, 4).await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_udp_a_refusal_or_an_answer_with_tcp_is_setup_refused() {
        for camera in [Camera::RefusesSetup, Camera::Open] {
            let (observation, _inbox) = next(probe(camera, "", RtspTransport::Udp).await).await;
            assert_eq!(
                observation,
                Observation::Unmeasured(Unmeasured::SetupRefused)
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_udp_a_closed_connection_ends_the_session() {
        let inbox = probe(Camera::UdpHangsUp, "", RtspTransport::Udp).await;
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(
            observation,
            Observation::Unreachable(Unreachable::ConnectFailed)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_tls_measures_a_server_the_roots_trust() {
        let authority = Authority::new();
        let identity = authority.issue_for("127.0.0.1");
        let inbox = probe_tls(Camera::Open, "", identity, authority.root(), true).await;
        let (first, inbox) = next(inbox).await;
        assert_measures_the_fake_stream(first);
        let (second, _inbox) = next(inbox).await;
        assert_measures_the_fake_stream(second);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_tls_authenticates_with_credentials_from_the_url() {
        let authority = Authority::new();
        let identity = authority.issue_for("127.0.0.1");
        let inbox = probe_tls(
            Camera::Locked,
            "admin:secret@",
            identity,
            authority.root(),
            true,
        )
        .await;
        let (observation, _inbox) = next(inbox).await;
        assert_measures_the_fake_stream(observation);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_tls_an_untrusted_certificate_is_refused_unless_verification_is_off() {
        let trusted = Authority::new();
        let unknown = Authority::new();
        let named = |name: &str| CertificateParams::new([name.to_owned()]).unwrap();
        let mut expired = named("127.0.0.1");
        expired.not_before = rcgen::date_time_ymd(2020, 1, 1);
        expired.not_after = rcgen::date_time_ymd(2021, 1, 1);
        let untrusted = [
            (&unknown, named("127.0.0.1")),
            (&trusted, named("cam.local")),
            (&trusted, expired),
        ];
        for (case, (issuer, params)) in untrusted.into_iter().enumerate() {
            let identity = issuer.issue(params.clone());
            let inbox = probe_tls(Camera::Open, "", identity, trusted.root(), true).await;
            let (observation, _inbox) = next(inbox).await;
            assert_eq!(
                observation,
                Observation::Unreachable(Unreachable::CertificateNotTrusted),
                "case {case}"
            );

            let identity = issuer.issue(params);
            let inbox = probe_tls(Camera::Open, "", identity, trusted.root(), false).await;
            let (observation, _inbox) = next(inbox).await;
            assert_measures_the_fake_stream(observation);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn over_tls_a_peer_that_does_not_speak_tls_fails_the_handshake() {
        let quiet = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let quiet_port = quiet.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = quiet.accept().await {
                tokio::spawn(serve(socket, Camera::Open));
            }
        });
        let blunt = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let blunt_port = blunt.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = blunt.accept().await {
                let _ = socket
                    .write_all(b"RTSP/1.0 400 Bad Request\r\nCSeq: 0\r\n\r\n")
                    .await;
            }
        });
        for port in [quiet_port, blunt_port] {
            let inbox = collect(format!("rtsps://127.0.0.1:{port}/live"));
            let (observation, _inbox) = next(inbox).await;
            assert_eq!(
                observation,
                Observation::Unreachable(Unreachable::TlsHandshakeFailed),
                "port {port}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_a_refused_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let inbox = collect(format!("rtsp://127.0.0.1:{port}/live"));
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(
            observation,
            Observation::Unreachable(Unreachable::ConnectFailed)
        );
    }
}
