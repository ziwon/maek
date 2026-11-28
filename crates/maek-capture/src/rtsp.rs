//! RTSP sessions found in TCP traffic by what the client sends, on any port.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use maek_proto::rtsp::{
    Decoder, Frame, Method, ReceivedRequest, RequestDecoder, Response, Transport,
};
use maek_proto::sdp::{MediaKind, SessionDescription, resolve_control};
use maek_proto::url::{Scheme, StreamUrl, redact};

use crate::discovery::Carrier;
use crate::tcp::Stream;
use crate::wire::Event;

/// One TCP segment, as far as RTSP needs it.
pub(crate) struct Segment<'a> {
    pub(crate) seq: u32,
    pub(crate) syn: bool,
    pub(crate) payload: &'a [u8],
}

/// Every TCP direction that carries, or may carry, RTSP, and the sessions
/// found on them.
#[derive(Debug, Default)]
pub(crate) struct Connections {
    halves: HashMap<(SocketAddr, SocketAddr), Half>,
    pub(crate) sessions: Vec<Session>,
}

/// One direction of a TCP connection.
#[derive(Debug)]
struct Half {
    stream: Stream,
    role: Role,
}

#[derive(Debug)]
enum Role {
    /// Opened with a SYN, so its first bytes, held here until there are
    /// enough, can be read in order and tell whether it is an RTSP client.
    Unknown(Vec<u8>),
    /// Client to server. The number is the session's index.
    Requests(RequestDecoder, usize),
    /// Server to client: responses and interleaved media.
    Responses(Decoder, usize),
}

impl Role {
    /// Whether a segment can start this direction's bytes afresh, after it
    /// lost its place or before it had one.
    fn resumes_at(&self, payload: &[u8]) -> bool {
        match self {
            Self::Unknown(_) => false,
            Self::Requests(..) => starts_request(payload),
            Self::Responses(..) => starts_response_or_frame(payload),
        }
    }

    fn restart(&mut self) {
        match self {
            Self::Unknown(head) => head.clear(),
            Self::Requests(decoder, _) => *decoder = RequestDecoder::new(),
            Self::Responses(decoder, _) => *decoder = Decoder::new(),
        }
    }
}

impl Connections {
    pub(crate) fn segment(
        &mut self,
        from: SocketAddr,
        to: SocketAddr,
        segment: Segment,
        sink: &mut impl FnMut(Event),
    ) {
        let key = (from, to);
        let mut seq = segment.seq;
        if segment.syn {
            seq = seq.wrapping_add(1);
            let half = self.halves.entry(key).or_insert(Half {
                stream: Stream::default(),
                role: Role::Unknown(Vec::new()),
            });
            half.stream = Stream::starting_at(seq);
            half.role.restart();
        }
        if segment.payload.is_empty() {
            return;
        }

        if !self.halves.contains_key(&key) {
            if !starts_request(segment.payload) {
                return;
            }
            self.open(from, to, Stream::starting_at(seq));
        }
        let Some(half) = self.halves.get_mut(&key) else {
            return;
        };
        if !half.stream.is_anchored() {
            if !half.role.resumes_at(segment.payload) {
                return;
            }
            half.stream = Stream::starting_at(seq);
            half.role.restart();
        }
        let Some(bytes) = half.stream.accept(seq, segment.payload) else {
            if matches!(half.role, Role::Unknown(_)) {
                self.halves.remove(&key);
            }
            return;
        };
        if bytes.is_empty() {
            return;
        }
        let bytes = match &mut half.role {
            Role::Unknown(head) => {
                head.extend_from_slice(&bytes);
                match request_start(head) {
                    None => return,
                    Some(false) => {
                        self.halves.remove(&key);
                        return;
                    }
                    Some(true) => {
                        let head = std::mem::take(head);
                        let Some(half) = self.halves.remove(&key) else {
                            return;
                        };
                        self.open(from, to, half.stream);
                        head
                    }
                }
            }
            _ => bytes,
        };
        self.deliver(key, &bytes, sink);
    }

    /// Starts a session for a client found sending requests from `client`
    /// to `server`, whose next bytes `stream` will deliver.
    fn open(&mut self, client: SocketAddr, server: SocketAddr, stream: Stream) {
        let index = self.sessions.len();
        self.sessions.push(Session::new(client, server));
        self.halves.insert(
            (client, server),
            Half {
                stream,
                role: Role::Requests(RequestDecoder::new(), index),
            },
        );
        let reply = self.halves.entry((server, client)).or_insert(Half {
            stream: Stream::default(),
            role: Role::Unknown(Vec::new()),
        });
        if matches!(reply.role, Role::Unknown(_)) {
            reply.role = Role::Responses(Decoder::new(), index);
        }
    }

    fn deliver(
        &mut self,
        key: (SocketAddr, SocketAddr),
        bytes: &[u8],
        sink: &mut impl FnMut(Event),
    ) {
        let Some(half) = self.halves.get_mut(&key) else {
            return;
        };
        let lost_place = match &mut half.role {
            Role::Unknown(_) => false,
            Role::Requests(decoder, index) => {
                decoder.push(bytes);
                let session = &mut self.sessions[*index];
                loop {
                    match decoder.next_request() {
                        Ok(Some(request)) => {
                            if let Some(url) = session.request(&request) {
                                sink(Event::Request {
                                    session: *index,
                                    state: session,
                                    method: request.method,
                                    url: &url,
                                });
                            }
                        }
                        Ok(None) => break false,
                        Err(_) => break true,
                    }
                }
            }
            Role::Responses(decoder, index) => {
                decoder.push(bytes);
                let session = &mut self.sessions[*index];
                loop {
                    match decoder.next_frame() {
                        Ok(Some(Frame::Response(response))) => {
                            session.response(&response);
                            sink(Event::Reply {
                                session: *index,
                                state: session,
                            });
                        }
                        Ok(Some(Frame::Interleaved { channel, payload })) => {
                            sink(Event::Interleaved {
                                session: *index,
                                channel,
                                payload: &payload,
                            });
                        }
                        Ok(None) => break false,
                        Err(_) => break true,
                    }
                }
            }
        };
        if lost_place {
            half.stream = Stream::default();
        }
    }
}

/// Whether bytes begin an RTSP request for an `rtsp://` URI: a method name,
/// a space, and the scheme. `None` while they are too few to tell.
fn request_start(bytes: &[u8]) -> Option<bool> {
    const LONGEST_METHOD: usize = "GET_PARAMETER".len();
    const SCHEME: &[u8] = b"rtsp://";
    let Some(space) = bytes
        .iter()
        .take(LONGEST_METHOD + 1)
        .position(|&b| b == b' ')
    else {
        let method_so_far = bytes.len() <= LONGEST_METHOD
            && bytes.iter().all(|&b| b.is_ascii_uppercase() || b == b'_');
        return if method_so_far { None } else { Some(false) };
    };
    let method = std::str::from_utf8(&bytes[..space])
        .ok()
        .and_then(Method::parse);
    let scheme = &bytes[space + 1..];
    let known = scheme.len().min(SCHEME.len());
    if method.is_none() || !scheme[..known].eq_ignore_ascii_case(&SCHEME[..known]) {
        Some(false)
    } else if known < SCHEME.len() {
        None
    } else {
        Some(true)
    }
}

fn starts_request(bytes: &[u8]) -> bool {
    request_start(bytes) == Some(true)
}

/// Whether bytes begin an RTSP response, or an interleaved frame of RTP or
/// RTCP, whose first byte carries version 2.
fn starts_response_or_frame(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RTSP/") || matches!(bytes, [b'$', _, _, _, first, ..] if first >> 6 == 2)
}

/// What one TCP connection's RTSP exchange showed.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) client: SocketAddr,
    pub(crate) server: SocketAddr,
    /// The best URL yet for the presentation, with the rank of the request
    /// that named it; lower is better.
    url: Option<(u8, String)>,
    /// Every `rtsp://` URL requested, without credentials, once each.
    pub(crate) urls: Vec<String>,
    /// The method and URI of each request not answered yet, by CSeq.
    awaiting: HashMap<u32, (Method, String)>,
    pub(crate) auth_required: bool,
    pub(crate) tracks: Option<usize>,
    /// The track maek measures, from the last DESCRIBE reply.
    described: Option<Described>,
    /// Each successful SETUP reply that named a transport, in order.
    setups: Vec<Setup>,
}

/// The track of a DESCRIBE reply's SDP that maek measures: the first video
/// track, or the first track when there is no video.
#[derive(Debug)]
struct Described {
    /// Its control URL, resolved the way a client resolves it for SETUP.
    control: String,
    clock: Clock,
}

#[derive(Debug)]
struct Setup {
    uri: String,
    transport: Transport,
}

/// What the SDP says of the measured track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clock {
    pub(crate) rate: Option<u32>,
    /// The track is video, so the RTP marker bit ends a frame.
    pub(crate) video: bool,
}

/// How the measured track's RTP reaches the client, as a SETUP reply set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// On this interleaved channel of the RTSP connection.
    Interleaved(u8),
    /// In datagrams from the server's address, from its RTP port when the
    /// reply named one, to the client's RTP port.
    Udp {
        server: IpAddr,
        server_port: Option<u16>,
        client: SocketAddr,
    },
}

impl Delivery {
    pub(crate) fn carries(&self, from: SocketAddr, to: SocketAddr) -> bool {
        match *self {
            Self::Interleaved(_) => false,
            Self::Udp {
                server,
                server_port,
                client,
            } => {
                from.ip() == server
                    && server_port.is_none_or(|port| port == from.port())
                    && to == client
            }
        }
    }
}

impl Session {
    fn new(client: SocketAddr, server: SocketAddr) -> Self {
        Self {
            client,
            server,
            url: None,
            urls: Vec::new(),
            awaiting: HashMap::new(),
            auth_required: false,
            tracks: None,
            described: None,
            setups: Vec::new(),
        }
    }

    /// The presentation's URL without credentials, if a request named one.
    pub(crate) fn url(&self) -> Option<&str> {
        self.url.as_ref().map(|(_, url)| url.as_str())
    }

    /// How the first SETUP reply said RTP would travel.
    pub(crate) fn carrier(&self) -> Option<Carrier> {
        self.setups.iter().find_map(|setup| {
            let transport = setup.transport;
            if transport.interleaved.is_some() {
                Some(Carrier::Tcp)
            } else if transport.client_port.is_some() || transport.server_port.is_some() {
                Some(Carrier::Udp)
            } else {
                None
            }
        })
    }

    /// Where SETUP replies said RTP over UDP would go.
    pub(crate) fn udp_destinations(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.setups.iter().filter_map(|setup| {
            let (rtp, _) = setup.transport.client_port?;
            Some(SocketAddr::new(self.client.ip(), rtp))
        })
    }

    /// The SDP's measured track, once the capture saw a DESCRIBE reply.
    pub(crate) fn clock(&self) -> Option<Clock> {
        self.described.as_ref().map(|described| described.clock)
    }

    /// How the measured track's RTP travels: as the SETUP of the SDP's
    /// track set it, or the first SETUP when none names that track.
    pub(crate) fn delivery(&self) -> Option<Delivery> {
        let named = self.setups.iter().find(|setup| {
            self.described
                .as_ref()
                .is_some_and(|described| setup.uri == described.control)
        });
        let transport = named.or(self.setups.first())?.transport;
        if let Some((rtp, _)) = transport.interleaved {
            return Some(Delivery::Interleaved(rtp));
        }
        let (rtp, _) = transport.client_port?;
        Some(Delivery::Udp {
            server: self.server.ip(),
            server_port: transport.server_port.map(|(rtp, _)| rtp),
            client: SocketAddr::new(self.client.ip(), rtp),
        })
    }

    /// Reads a request. Returns its URL without credentials when it asks
    /// for an `rtsp://` URL.
    fn request(&mut self, request: &ReceivedRequest) -> Option<String> {
        if let Some(cseq) = request.cseq() {
            self.awaiting
                .insert(cseq, (request.method, request.uri.clone()));
        }
        if !StreamUrl::parse(&request.uri).is_ok_and(|url| url.scheme == Scheme::Rtsp) {
            return None;
        }
        let url = redact(&request.uri);
        if !self.urls.contains(&url) {
            self.urls.push(url.clone());
        }
        // DESCRIBE names the presentation and PLAY its aggregate; SETUP
        // names a track, which serves only when nothing better was seen.
        let rank = match request.method {
            Method::Describe => 0,
            Method::Play => 1,
            Method::Setup => 3,
            _ => 2,
        };
        if self.url.as_ref().is_none_or(|(best, _)| rank < *best) {
            self.url = Some((rank, url.clone()));
        }
        Some(url)
    }

    fn response(&mut self, response: &Response) {
        if response.status == 401 {
            self.auth_required = true;
        }
        let asked = response.cseq().and_then(|cseq| self.awaiting.remove(&cseq));
        if !response.is_success() {
            return;
        }
        match asked {
            Some((Method::Describe, uri)) => {
                let sdp = SessionDescription::parse(&String::from_utf8_lossy(&response.body));
                self.tracks = Some(sdp.media.len());
                let base = response
                    .header("Content-Base")
                    .or(response.header("Content-Location"))
                    .unwrap_or(&uri);
                let measured = sdp
                    .media
                    .iter()
                    .find(|media| media.kind == MediaKind::Video)
                    .or(sdp.media.first());
                self.described = measured.map(|media| Described {
                    control: resolve_control(base, media.control.as_deref().unwrap_or_default()),
                    clock: Clock {
                        rate: media.clock_rate,
                        video: media.kind == MediaKind::Video,
                    },
                });
            }
            Some((Method::Setup, uri)) => {
                if let Some(transport) = response.transport() {
                    self.setups.push(Setup { uri, transport });
                }
            }
            _ => {}
        }
    }
}
