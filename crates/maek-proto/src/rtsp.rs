//! RTSP/1.0 messages (RFC 2326): request serialization, incremental response
//! parsing, and interleaved (`$`-framed) data on the same TCP stream.

use std::fmt::Write as _;

use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Options,
    Describe,
    Setup,
    Play,
    Teardown,
    GetParameter,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Options => "OPTIONS",
            Self::Describe => "DESCRIBE",
            Self::Setup => "SETUP",
            Self::Play => "PLAY",
            Self::Teardown => "TEARDOWN",
            Self::GetParameter => "GET_PARAMETER",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    method: Method,
    uri: String,
    cseq: u32,
    headers: Vec<(&'static str, String)>,
}

impl Request {
    pub fn new(method: Method, uri: impl Into<String>, cseq: u32) -> Self {
        Self {
            method,
            uri: uri.into(),
            cseq,
            headers: Vec::new(),
        }
    }

    #[must_use]
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// Serializes the request. Line breaks inside the URI or a header value
    /// are dropped, so no value can smuggle in an extra header.
    pub fn encode(&self) -> String {
        let single_line = |text: &str| text.replace(['\r', '\n'], "");
        let mut out = format!(
            "{} {} RTSP/1.0\r\nCSeq: {}\r\n",
            self.method.as_str(),
            single_line(&self.uri),
            self.cseq
        );
        for (name, value) in &self.headers {
            let _ = write!(out, "{name}: {}\r\n", single_line(value));
        }
        out.push_str("\r\n");
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The first header with this name, compared case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every header with this name, for headers such as `WWW-Authenticate`
    /// that servers repeat.
    pub fn headers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.headers
            .iter()
            .filter(move |(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn cseq(&self) -> Option<u32> {
        self.header("CSeq")?.parse().ok()
    }

    pub fn session(&self) -> Option<Session<'_>> {
        let value = self.header("Session")?;
        let mut params = value.split(';').map(str::trim);
        let id = params.next().filter(|id| !id.is_empty())?;
        let timeout_secs = params
            .filter_map(|param| param.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("timeout"))
            .and_then(|(_, secs)| secs.trim().parse().ok());
        Some(Session { id, timeout_secs })
    }

    pub fn transport(&self) -> Option<Transport> {
        self.header("Transport").map(Transport::parse)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session<'a> {
    pub id: &'a str,
    pub timeout_secs: Option<u32>,
}

/// The parts of a `Transport` header a receiver needs. Each pair is
/// `(RTP, RTCP)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Transport {
    pub interleaved: Option<(u8, u8)>,
    pub client_port: Option<(u16, u16)>,
    pub server_port: Option<(u16, u16)>,
    pub ssrc: Option<u32>,
}

impl Transport {
    pub fn parse(value: &str) -> Self {
        let mut transport = Self::default();
        let first = value.split(',').next().unwrap_or(value);
        for param in first.split(';') {
            let Some((key, value)) = param.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "interleaved" => transport.interleaved = parse_pair(value),
                "client_port" => transport.client_port = parse_pair(value),
                "server_port" => transport.server_port = parse_pair(value),
                "ssrc" => transport.ssrc = u32::from_str_radix(value, 16).ok(),
                _ => {}
            }
        }
        transport
    }
}

/// Parses `a-b`, or a lone `a` as `(a, a + 1)`.
fn parse_pair<T>(text: &str) -> Option<(T, T)>
where
    T: std::str::FromStr + Copy + TryFrom<u32> + Into<u32>,
{
    match text.split_once('-') {
        Some((first, second)) => Some((first.trim().parse().ok()?, second.trim().parse().ok()?)),
        None => {
            let first: T = text.parse().ok()?;
            let second = T::try_from(first.into() + 1).ok()?;
            Some((first, second))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Response(Response),
    /// Binary data multiplexed onto the RTSP connection (RFC 2326 §10.12).
    Interleaved {
        channel: u8,
        payload: Vec<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DecodeError {
    #[error("peer sent data that is neither an RTSP response nor an interleaved frame")]
    NotRtsp,
    #[error("malformed RTSP status line")]
    BadStatusLine,
    #[error("RTSP response exceeds the size limit")]
    TooLarge,
}

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 4 * 1024 * 1024;
const HEAD_END: &[u8] = b"\r\n\r\n";

/// Splits the bytes read from an RTSP connection into frames.
///
/// Feed it whatever the socket returns with [`push`](Self::push), then call
/// [`next_frame`](Self::next_frame) until it returns `Ok(None)`. After an
/// error the stream position is lost and the connection must be closed.
#[derive(Debug, Default)]
pub struct Decoder {
    buffer: Vec<u8>,
    consumed: usize,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buffer.drain(..self.consumed);
        self.consumed = 0;
        self.buffer.extend_from_slice(data);
    }

    pub fn next_frame(&mut self) -> Result<Option<Frame>, DecodeError> {
        // Servers may put blank lines between messages; no frame starts with one.
        while matches!(self.buffer.get(self.consumed), Some(b'\r' | b'\n')) {
            self.consumed += 1;
        }
        let pending = &self.buffer[self.consumed..];
        let Some(&first) = pending.first() else {
            return Ok(None);
        };

        if first == b'$' {
            let Some(&[_, channel, high, low]) = pending.first_chunk::<4>() else {
                return Ok(None);
            };
            let end = 4 + usize::from(u16::from_be_bytes([high, low]));
            let Some(payload) = pending.get(4..end) else {
                return Ok(None);
            };
            let frame = Frame::Interleaved {
                channel,
                payload: payload.to_vec(),
            };
            self.consumed += end;
            return Ok(Some(frame));
        }

        const MAGIC: &[u8] = b"RTSP/";
        let known = pending.len().min(MAGIC.len());
        if pending[..known] != MAGIC[..known] {
            return Err(DecodeError::NotRtsp);
        }
        let Some(head_len) = pending
            .windows(HEAD_END.len())
            .position(|window| window == HEAD_END)
        else {
            return if pending.len() > MAX_HEAD {
                Err(DecodeError::TooLarge)
            } else {
                Ok(None)
            };
        };
        if head_len > MAX_HEAD {
            return Err(DecodeError::TooLarge);
        }

        let mut response = parse_head(&String::from_utf8_lossy(&pending[..head_len]))?;
        let body_len = response
            .header("Content-Length")
            .and_then(|length| length.parse::<usize>().ok())
            .unwrap_or(0);
        if body_len > MAX_BODY {
            return Err(DecodeError::TooLarge);
        }
        let body_start = head_len + HEAD_END.len();
        let Some(body) = pending.get(body_start..body_start + body_len) else {
            return Ok(None);
        };
        response.body = body.to_vec();
        self.consumed += body_start + body_len;
        Ok(Some(Frame::Response(response)))
    }
}

fn parse_head(head: &str) -> Result<Response, DecodeError> {
    let mut lines = head.split("\r\n");
    let mut status_line = lines.next().unwrap_or_default().splitn(3, ' ');
    let _version = status_line.next();
    let status = status_line
        .next()
        .and_then(|status| status.parse().ok())
        .ok_or(DecodeError::BadStatusLine)?;
    let reason = status_line.next().unwrap_or_default().to_owned();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok(Response {
        status,
        reason,
        headers,
        body: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(frame: Option<Frame>) -> Response {
        match frame {
            Some(Frame::Response(response)) => response,
            other => panic!("expected a response, got {other:?}"),
        }
    }

    #[test]
    fn encodes_a_request() {
        let request = Request::new(Method::Setup, "rtsp://cam/s/track1", 3)
            .header("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")
            .header("User-Agent", "maek");
        assert_eq!(
            request.encode(),
            "SETUP rtsp://cam/s/track1 RTSP/1.0\r\n\
             CSeq: 3\r\n\
             Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\
             User-Agent: maek\r\n\
             \r\n"
        );
    }

    #[test]
    fn encoding_drops_line_breaks_from_values() {
        let request = Request::new(Method::Options, "rtsp://cam/s\r\nEvil: 1", 1)
            .header("Authorization", "Basic abc\r\nEvil: 2");
        assert_eq!(
            request.encode(),
            "OPTIONS rtsp://cam/sEvil: 1 RTSP/1.0\r\nCSeq: 1\r\nAuthorization: Basic abcEvil: 2\r\n\r\n"
        );
    }

    #[test]
    fn decodes_a_response_with_a_body() {
        let mut decoder = Decoder::new();
        decoder.push(
            b"RTSP/1.0 200 OK\r\nCSeq: 2\r\ncontent-length: 5\r\nContent-Type: application/sdp\r\n\r\nv=0\r\n",
        );
        let response = response(decoder.next_frame().unwrap());
        assert_eq!(response.status, 200);
        assert_eq!(response.reason, "OK");
        assert!(response.is_success());
        assert_eq!(response.cseq(), Some(2));
        assert_eq!(response.header("content-type"), Some("application/sdp"));
        assert_eq!(response.body, b"v=0\r\n");
        assert_eq!(decoder.next_frame(), Ok(None));
    }

    #[test]
    fn waits_for_the_rest_of_a_split_response() {
        let wire = b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nContent-Length: 4\r\n\r\nbody";
        let mut decoder = Decoder::new();
        for byte in &wire[..wire.len() - 1] {
            decoder.push(std::slice::from_ref(byte));
            assert_eq!(decoder.next_frame(), Ok(None));
        }
        decoder.push(&wire[wire.len() - 1..]);
        let response = response(decoder.next_frame().unwrap());
        assert_eq!(response.status, 401);
        assert_eq!(response.reason, "Unauthorized");
        assert_eq!(response.body, b"body");
    }

    #[test]
    fn decodes_interleaved_frames_around_a_response() {
        let mut decoder = Decoder::new();
        decoder.push(b"$\x00\x00\x03abc");
        decoder.push(b"RTSP/1.0 200 OK\r\nCSeq: 9\r\n\r\n");
        decoder.push(b"\r\n$\x01\x00\x00$\x00\x00\x02$$");
        assert_eq!(
            decoder.next_frame(),
            Ok(Some(Frame::Interleaved {
                channel: 0,
                payload: b"abc".to_vec()
            }))
        );
        assert_eq!(response(decoder.next_frame().unwrap()).cseq(), Some(9));
        assert_eq!(
            decoder.next_frame(),
            Ok(Some(Frame::Interleaved {
                channel: 1,
                payload: Vec::new()
            }))
        );
        assert_eq!(
            decoder.next_frame(),
            Ok(Some(Frame::Interleaved {
                channel: 0,
                payload: b"$$".to_vec()
            }))
        );
        assert_eq!(decoder.next_frame(), Ok(None));
    }

    #[test]
    fn waits_for_the_rest_of_a_split_interleaved_frame() {
        let mut decoder = Decoder::new();
        decoder.push(b"$\x00\x00");
        assert_eq!(decoder.next_frame(), Ok(None));
        decoder.push(b"\x02a");
        assert_eq!(decoder.next_frame(), Ok(None));
        decoder.push(b"b");
        assert_eq!(
            decoder.next_frame(),
            Ok(Some(Frame::Interleaved {
                channel: 0,
                payload: b"ab".to_vec()
            }))
        );
    }

    #[test]
    fn reports_a_desynchronized_stream() {
        let mut decoder = Decoder::new();
        decoder.push(b"RT");
        assert_eq!(decoder.next_frame(), Ok(None));
        decoder.push(b"X");
        assert_eq!(decoder.next_frame(), Err(DecodeError::NotRtsp));

        let mut decoder = Decoder::new();
        decoder.push(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        assert_eq!(decoder.next_frame(), Err(DecodeError::NotRtsp));
    }

    #[test]
    fn rejects_bad_status_lines_and_oversized_messages() {
        let mut decoder = Decoder::new();
        decoder.push(b"RTSP/1.0 abc\r\n\r\n");
        assert_eq!(decoder.next_frame(), Err(DecodeError::BadStatusLine));

        let mut decoder = Decoder::new();
        decoder.push(b"RTSP/1.0 200 OK\r\nContent-Length: 999999999\r\n\r\n");
        assert_eq!(decoder.next_frame(), Err(DecodeError::TooLarge));

        let mut decoder = Decoder::new();
        decoder.push(b"RTSP/1.0 200 OK\r\n");
        decoder.push(&vec![b'a'; MAX_HEAD + 1]);
        assert_eq!(decoder.next_frame(), Err(DecodeError::TooLarge));
    }

    #[test]
    fn repeated_headers_are_all_available() {
        let mut decoder = Decoder::new();
        decoder.push(
            b"RTSP/1.0 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"r\", nonce=\"n\"\r\nWWW-Authenticate: Basic realm=\"r\"\r\n\r\n",
        );
        let response = response(decoder.next_frame().unwrap());
        let challenges: Vec<_> = response.headers("www-authenticate").collect();
        assert_eq!(
            challenges,
            ["Digest realm=\"r\", nonce=\"n\"", "Basic realm=\"r\""]
        );
    }

    #[test]
    fn session_header() {
        let mut decoder = Decoder::new();
        decoder.push(b"RTSP/1.0 200 OK\r\nSession: 12345678;timeout=60\r\n\r\n");
        let with_timeout = response(decoder.next_frame().unwrap());
        assert_eq!(
            with_timeout.session(),
            Some(Session {
                id: "12345678",
                timeout_secs: Some(60)
            })
        );

        decoder.push(b"RTSP/1.0 200 OK\r\nSession: abc\r\n\r\n");
        let without_timeout = response(decoder.next_frame().unwrap());
        assert_eq!(
            without_timeout.session(),
            Some(Session {
                id: "abc",
                timeout_secs: None
            })
        );
    }

    #[test]
    fn transport_header() {
        assert_eq!(
            Transport::parse("RTP/AVP/TCP;unicast;interleaved=2-3;ssrc=0A1B2C3D;mode=\"PLAY\""),
            Transport {
                interleaved: Some((2, 3)),
                ssrc: Some(0x0a1b_2c3d),
                ..Transport::default()
            }
        );
        assert_eq!(
            Transport::parse("RTP/AVP;unicast;client_port=5000-5001;server_port=6970-6971"),
            Transport {
                client_port: Some((5000, 5001)),
                server_port: Some((6970, 6971)),
                ..Transport::default()
            }
        );
        assert_eq!(
            Transport::parse("RTP/AVP/TCP;interleaved=4").interleaved,
            Some((4, 5))
        );
        assert_eq!(
            Transport::parse("RTP/AVP/TCP;interleaved=255").interleaved,
            None
        );
    }
}
