//! Active RTSP collector for `rtsp://`.
//!
//! Holds one RTSP session open for as long as it works: DESCRIBE, SETUP of
//! one track over TCP-interleaved transport, PLAY, then one observation per
//! interval from the RTP packets that arrive.
//!
//! Over TCP the transport itself retransmits, so the loss measured here is
//! what the server dropped before sending, not loss on the network path.

use std::convert::Infallible;
use std::hash::{BuildHasher as _, RandomState};
use std::num::NonZeroU32;
use std::sync::mpsc::Sender;
use std::time::Duration;

use maek_proto::auth::{Challenge, ClientNonce};
use maek_proto::rtsp::{Decoder, Frame, Method, Request, Response};
use maek_proto::sdp::{MediaKind, SessionDescription, resolve_control};
use maek_proto::url::{Credentials, StreamUrl};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval_at, timeout};

use super::End;
use super::track::Track;
use crate::model::{Observation, StreamId, Unmeasured, Unreachable};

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
    id: &StreamId,
    url: &StreamUrl,
    interval: Duration,
    observations: &Sender<(StreamId, Observation)>,
) -> Result<Infallible, End> {
    let request_uri = url.request_uri();

    let started = Instant::now();
    let stream = within(
        CONNECT_TIMEOUT,
        TcpStream::connect((url.host.as_str(), url.port)),
    )
    .await?
    .map_err(|_| Unreachable::ConnectFailed)?;
    let mut connection = Connection::new(stream);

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

    let setup = connection
        .request(
            Method::Setup,
            &track_uri,
            &[("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")],
        )
        .await?;
    let session = setup
        .session()
        .filter(|_| setup.is_success())
        .ok_or(Unmeasured::SetupRefused)?;
    let session_id = session.id.to_owned();
    let session_timeout = session.timeout_secs.unwrap_or(DEFAULT_SESSION_TIMEOUT_SECS);
    let rtp_channel = setup
        .transport()
        .and_then(|transport| transport.interleaved)
        .map_or(0, |(rtp, _rtcp)| rtp);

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
    let mut last_measured = playing_since;
    let mut report = interval_at(playing_since + interval, interval);
    report.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Half the timeout leaves room for one lost keepalive.
    let keepalive_period = Duration::from_secs(u64::from(session_timeout / 2).max(1));
    let mut keepalive = interval_at(playing_since + keepalive_period, keepalive_period);

    loop {
        tokio::select! {
            frame = connection.read_frame() => {
                if let Frame::Interleaved { channel, payload } = frame?
                    && channel == rtp_channel
                {
                    track.packet(&payload, playing_since.elapsed());
                }
            }
            now = report.tick() => {
                let observation = match track.sample(now - window_start, Some(setup_latency_ms)) {
                    Some(sample) => {
                        last_measured = now;
                        Observation::Measured(sample)
                    }
                    None if now - last_measured >= stall_limit => {
                        return Err(Unmeasured::NoPackets.into());
                    }
                    None => Observation::Unmeasured(Unmeasured::NoPackets),
                };
                window_start = now;
                observations
                    .send((id.clone(), observation))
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
    stream: TcpStream,
    decoder: Decoder,
    cseq: u32,
    auth: Option<Auth>,
}

impl Connection {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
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
        self.stream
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
            match self.stream.read(&mut chunk).await {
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
    use tokio::net::TcpListener;
    use tokio::time::sleep;

    use super::super::testing::*;
    use super::*;

    #[derive(Clone, Copy)]
    enum Camera {
        Open,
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
    async fn serve(mut socket: TcpStream, camera: Camera) {
        let mut inbox = Vec::new();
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
            if socket.write_all(response.as_bytes()).await.is_err() {
                return;
            }

            if method == "PLAY" {
                for sequence in (0..u16::MAX).filter(|sequence| sequence % 10 != 9) {
                    let packet = rtp(sequence, 7, sequence % 5 == 0);
                    let mut frame = vec![b'$', 4, 0, packet.len() as u8];
                    frame.extend_from_slice(&packet);
                    // A frame on the RTCP channel, which the probe must skip.
                    frame.extend_from_slice(b"$\x05\x00\x04junk");
                    if socket.write_all(&frame).await.is_err() {
                        return;
                    }
                    sleep(Duration::from_millis(2)).await;
                }
            }
        }
    }

    /// Starts a fake camera and a collector pointed at it.
    async fn probe(camera: Camera, user_info: &str) -> Inbox {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, camera));
            }
        });
        collect(format!("rtsp://{user_info}127.0.0.1:{port}/live"))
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
        let inbox = probe(Camera::Open, "").await;
        let (first, inbox) = next(inbox).await;
        assert_measures_the_fake_stream(first);
        let (second, _inbox) = next(inbox).await;
        assert_measures_the_fake_stream(second);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticates_with_credentials_from_the_url() {
        let inbox = probe(Camera::Locked, "admin:secret@").await;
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
            let inbox = probe(camera, user_info).await;
            let (observation, _inbox) = next(inbox).await;
            assert_eq!(observation, Observation::Unmeasured(reason));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reports_a_peer_that_is_not_an_rtsp_server() {
        let inbox = probe(Camera::NotRtsp, "").await;
        let (observation, _inbox) = next(inbox).await;
        assert_eq!(
            observation,
            Observation::Unreachable(Unreachable::BadResponse)
        );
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
