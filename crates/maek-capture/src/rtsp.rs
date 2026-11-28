//! RTSP sessions found in TCP traffic by what the client sends, on any port.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use maek_proto::rtsp::{Decoder, Frame, Method, ReceivedRequest, RequestDecoder, Response};
use maek_proto::sdp::SessionDescription;
use maek_proto::url::{Scheme, StreamUrl, redact};

use crate::discovery::Carrier;
use crate::rtp::{self, Traffic};
use crate::tcp::Stream;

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
        at: Duration,
        from: SocketAddr,
        to: SocketAddr,
        segment: Segment,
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
        self.deliver(at, key, &bytes);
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

    fn deliver(&mut self, at: Duration, key: (SocketAddr, SocketAddr), bytes: &[u8]) {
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
                        Ok(Some(request)) => session.request(request),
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
                        Ok(Some(Frame::Response(response))) => session.response(&response),
                        Ok(Some(Frame::Interleaved { payload, .. })) => {
                            session.interleaved(at, &payload);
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
    /// The method of each request not answered yet, by CSeq.
    awaiting: HashMap<u32, Method>,
    pub(crate) auth_required: bool,
    pub(crate) tracks: Option<usize>,
    pub(crate) carrier: Option<Carrier>,
    /// Where SETUP replies said RTP over UDP would go.
    pub(crate) udp_destinations: Vec<SocketAddr>,
    /// RTP interleaved on the connection.
    pub(crate) media: Option<Traffic>,
}

impl Session {
    fn new(client: SocketAddr, server: SocketAddr) -> Self {
        Self {
            client,
            server,
            url: None,
            awaiting: HashMap::new(),
            auth_required: false,
            tracks: None,
            carrier: None,
            udp_destinations: Vec::new(),
            media: None,
        }
    }

    /// The presentation's URL without credentials, if a request named one.
    pub(crate) fn url(&self) -> Option<&str> {
        self.url.as_ref().map(|(_, url)| url.as_str())
    }

    fn request(&mut self, request: ReceivedRequest) {
        if let Some(cseq) = request.cseq() {
            self.awaiting.insert(cseq, request.method);
        }
        // DESCRIBE names the presentation and PLAY its aggregate; SETUP
        // names a track, which serves only when nothing better was seen.
        let rank = match request.method {
            Method::Describe => 0,
            Method::Play => 1,
            Method::Setup => 3,
            _ => 2,
        };
        let is_rtsp = StreamUrl::parse(&request.uri).is_ok_and(|url| url.scheme == Scheme::Rtsp);
        if is_rtsp && self.url.as_ref().is_none_or(|(best, _)| rank < *best) {
            self.url = Some((rank, redact(&request.uri)));
        }
    }

    fn response(&mut self, response: &Response) {
        if response.status == 401 {
            self.auth_required = true;
        }
        let method = response.cseq().and_then(|cseq| self.awaiting.remove(&cseq));
        if !response.is_success() {
            return;
        }
        match method {
            Some(Method::Describe) => {
                let sdp = SessionDescription::parse(&String::from_utf8_lossy(&response.body));
                self.tracks = Some(sdp.media.len());
            }
            Some(Method::Setup) => {
                let Some(transport) = response.transport() else {
                    return;
                };
                let carrier = if transport.interleaved.is_some() {
                    Some(Carrier::Tcp)
                } else if transport.client_port.is_some() || transport.server_port.is_some() {
                    Some(Carrier::Udp)
                } else {
                    None
                };
                self.carrier = self.carrier.or(carrier);
                if let Some((rtp, _)) = transport.client_port {
                    self.udp_destinations
                        .push(SocketAddr::new(self.client.ip(), rtp));
                }
            }
            _ => {}
        }
    }

    fn interleaved(&mut self, at: Duration, payload: &[u8]) {
        if !rtp::is_media(payload) {
            return;
        }
        match &mut self.media {
            Some(media) => media.add(at, payload.len()),
            None => self.media = Some(Traffic::new(at, payload.len())),
        }
    }
}
