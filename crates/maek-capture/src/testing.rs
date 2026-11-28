//! Frames for tests to feed [`Discovery`](crate::Discovery) and
//! [`Tap`](crate::Tap): TCP, UDP, RTSP messages and RTP packets.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use etherparse::{IpHeaders, PacketBuilder, PacketBuilderStep};

/// A capture time that falls on a whole second.
pub const START: Duration = Duration::from_secs(1_764_300_000);

pub fn addr(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

pub fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

pub fn ip_step(from: IpAddr, to: IpAddr) -> PacketBuilderStep<IpHeaders> {
    let link = PacketBuilder::ethernet2([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
    match (from, to) {
        (IpAddr::V4(from), IpAddr::V4(to)) => link.ipv4(from.octets(), to.octets(), 64),
        (IpAddr::V6(from), IpAddr::V6(to)) => link.ipv6(from.octets(), to.octets(), 64),
        _ => panic!("{from} and {to} are of different families"),
    }
}

pub fn tcp_frame(from: SocketAddr, to: SocketAddr, seq: u32, syn: bool, payload: &[u8]) -> Vec<u8> {
    let step = ip_step(from.ip(), to.ip()).tcp(from.port(), to.port(), seq, 64_000);
    let step = if syn { step.syn() } else { step.ack(1) };
    let mut frame = Vec::new();
    step.write(&mut frame, payload).unwrap();
    frame
}

pub fn udp_frame(from: SocketAddr, to: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    ip_step(from.ip(), to.ip())
        .udp(from.port(), to.port())
        .write(&mut frame, payload)
        .unwrap();
    frame
}

/// An RTP packet of `ssrc` with `payload` bytes after the 12-byte header.
pub fn rtp(ssrc: u32, sequence: u16, payload: usize) -> Vec<u8> {
    rtp_with(ssrc, sequence, u32::from(sequence) * 3600, false, payload)
}

/// An RTP packet of payload type 96 with every header field given.
pub fn rtp_with(ssrc: u32, sequence: u16, timestamp: u32, marker: bool, payload: usize) -> Vec<u8> {
    let mut packet = vec![0x80, 96 | (u8::from(marker) << 7)];
    packet.extend(sequence.to_be_bytes());
    packet.extend(timestamp.to_be_bytes());
    packet.extend(ssrc.to_be_bytes());
    packet.resize(12 + payload, 0xab);
    packet
}

pub fn interleaved(channel: u8, packet: &[u8]) -> Vec<u8> {
    let mut frame = vec![b'$', channel];
    frame.extend((packet.len() as u16).to_be_bytes());
    frame.extend(packet);
    frame
}

pub fn request(line: &str, cseq: u32, headers: &str) -> Vec<u8> {
    format!("{line} RTSP/1.0\r\nCSeq: {cseq}\r\n{headers}\r\n").into_bytes()
}

pub fn response(cseq: u32, status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[derive(Clone, Copy)]
pub enum Side {
    Client,
    Server,
}

/// Both directions of a TCP connection, tracking sequence numbers. The
/// server's start near `u32::MAX`, so its bytes cross the wraparound.
pub struct Connection {
    pub client: SocketAddr,
    pub server: SocketAddr,
    next: [u32; 2],
}

impl Connection {
    pub fn new(client: &str, server: &str) -> Self {
        Self {
            client: addr(client),
            server: addr(server),
            next: [1_000, u32::MAX - 60],
        }
    }

    pub fn handshake(&mut self) -> Vec<Vec<u8>> {
        let frames = vec![
            tcp_frame(self.client, self.server, self.next[0], true, b""),
            tcp_frame(self.server, self.client, self.next[1], true, b""),
        ];
        self.next = self.next.map(|seq| seq.wrapping_add(1));
        frames
    }

    /// The segments that carry `bytes` from `side`, cut before each offset
    /// in `cuts`, in sending order.
    pub fn send(&mut self, side: Side, bytes: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
        let (from, to) = match side {
            Side::Client => (self.client, self.server),
            Side::Server => (self.server, self.client),
        };
        let next = &mut self.next[side as usize];
        let mut frames = Vec::new();
        let mut start = 0;
        for end in cuts.iter().copied().chain([bytes.len()]) {
            frames.push(tcp_frame(from, to, *next, false, &bytes[start..end]));
            *next = next.wrapping_add((end - start) as u32);
            start = end;
        }
        frames
    }

    /// The one segment that carries `bytes` from `side`.
    pub fn segment(&mut self, side: Side, bytes: &[u8]) -> Vec<u8> {
        self.send(side, bytes, &[]).remove(0)
    }
}
