//! Captured frames decoded into what they carry: UDP datagrams, IGMP
//! reports, and the RTSP sessions found in TCP with their requests, replies
//! and interleaved media. [`Discovery`](crate::Discovery) and
//! [`Tap`](crate::Tap) both read frames through it.

use std::net::{IpAddr, SocketAddr};

use etherparse::{IgmpSlice, NetSlice, SlicedPacket, TransportSlice};
use maek_proto::rtsp::Method;

use crate::rtsp::{Connections, Segment, Session};

/// How each frame of a capture begins, from the capture's link type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Ethernet,
    /// Linux "cooked" frames, as from the `any` interface.
    LinuxSll,
    /// Each frame is an IPv4 or IPv6 packet.
    RawIp,
    /// BSD loopback: a 4-byte address family, then the IP packet.
    Loopback,
}

/// What a frame carried. A frame can carry several, or none.
#[derive(Clone, Copy)]
pub(crate) enum Event<'a> {
    Udp {
        from: SocketAddr,
        to: SocketAddr,
        payload: &'a [u8],
    },
    Igmp {
        member: IpAddr,
        report: &'a IgmpSlice<'a>,
    },
    /// A client asked for an `rtsp://` URL on the session at index `session`.
    Request {
        session: usize,
        state: &'a Session,
        method: Method,
        /// The request URL without credentials.
        url: &'a str,
    },
    /// The server answered a request on the session.
    Reply { session: usize, state: &'a Session },
    /// Data the server interleaved on the session's connection.
    Interleaved {
        session: usize,
        channel: u8,
        payload: &'a [u8],
    },
}

/// The frame decoder, with the TCP connections it follows.
#[derive(Debug)]
pub(crate) struct Wire {
    link: Link,
    tcp: Connections,
}

impl Wire {
    pub(crate) fn new(link: Link) -> Self {
        Self {
            link,
            tcp: Connections::default(),
        }
    }

    /// Every RTSP session found so far, by index.
    pub(crate) fn sessions(&self) -> &[Session] {
        &self.tcp.sessions
    }

    /// Decodes one frame and hands `sink` what it carried. Frames that do
    /// not parse, or carry nothing of interest, yield nothing.
    pub(crate) fn push(&mut self, frame: &[u8], sink: &mut impl FnMut(Event)) {
        let sliced = match self.link {
            Link::Ethernet => SlicedPacket::from_ethernet(frame),
            Link::LinuxSll => SlicedPacket::from_linux_sll(frame),
            Link::RawIp => SlicedPacket::from_ip(frame),
            Link::Loopback => match frame.get(4..) {
                Some(packet) => SlicedPacket::from_ip(packet),
                None => return,
            },
        };
        let Ok(packet) = sliced else {
            return;
        };
        let (source, destination): (IpAddr, IpAddr) = match &packet.net {
            Some(NetSlice::Ipv4(ip)) => (
                ip.header().source_addr().into(),
                ip.header().destination_addr().into(),
            ),
            Some(NetSlice::Ipv6(ip)) => (
                ip.header().source_addr().into(),
                ip.header().destination_addr().into(),
            ),
            _ => return,
        };
        match &packet.transport {
            Some(TransportSlice::Tcp(tcp)) => self.tcp.segment(
                SocketAddr::new(source, tcp.source_port()),
                SocketAddr::new(destination, tcp.destination_port()),
                Segment {
                    seq: tcp.sequence_number(),
                    syn: tcp.syn(),
                    payload: tcp.payload(),
                },
                sink,
            ),
            Some(TransportSlice::Udp(udp)) => sink(Event::Udp {
                from: SocketAddr::new(source, udp.source_port()),
                to: SocketAddr::new(destination, udp.destination_port()),
                payload: udp.payload(),
            }),
            Some(TransportSlice::Igmp(report)) => sink(Event::Igmp {
                member: source,
                report,
            }),
            _ => {}
        }
    }
}
