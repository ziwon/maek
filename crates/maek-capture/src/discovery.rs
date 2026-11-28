//! [`Discovery`]: what captured frames show about streams worth monitoring.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use etherparse::igmp::ReportGroupRecordType;
use etherparse::{IgmpSlice, NetSlice, SlicedPacket, TransportSlice};

use crate::rtp::{Flow, Traffic};
use crate::rtsp::{Connections, Segment};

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

/// Accumulates what a capture's frames show: RTSP sessions, RTP flows over
/// UDP, and multicast group joins.
///
/// It is sans-I/O. Each frame comes with the time it was captured, which is
/// the only clock it uses.
#[derive(Debug)]
pub struct Discovery {
    link: Link,
    frames: u64,
    /// The earliest and latest frame times.
    span: Option<(Duration, Duration)>,
    tcp: Connections,
    udp: HashMap<(SocketAddr, SocketAddr), Flow>,
    joins: BTreeMap<Ipv4Addr, BTreeSet<IpAddr>>,
}

/// Everything [`Discovery`] found, each list in a stable order.
#[derive(Debug, Clone, PartialEq)]
pub struct Findings {
    pub frames: u64,
    /// From the earliest frame to the latest.
    pub span: Duration,
    /// One per URL, by URL.
    pub rtsp: Vec<RtspStream>,
    /// One per group and port.
    pub multicast: Vec<MulticastStream>,
    /// RTP flows to a unicast address that no RTSP session set up.
    pub unicast: Vec<RtpFlow>,
    /// Groups a host joined that no RTP flow was seen going to.
    pub silent_groups: Vec<Group>,
}

impl Findings {
    pub fn is_empty(&self) -> bool {
        self.rtsp.is_empty()
            && self.multicast.is_empty()
            && self.unicast.is_empty()
            && self.silent_groups.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtspStream {
    /// The presentation URL, without credentials.
    pub url: String,
    pub server: SocketAddr,
    pub clients: BTreeSet<IpAddr>,
    /// A request was answered `401 Unauthorized`.
    pub auth_required: bool,
    /// How the first SETUP reply said RTP would travel.
    pub carrier: Option<Carrier>,
    /// Media sections in the DESCRIBE reply.
    pub tracks: Option<usize>,
    /// The RTP of the busiest session for this URL, interleaved or in the
    /// UDP flows its SETUP replies set up.
    pub media: Option<Rate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    /// Interleaved on the RTSP connection.
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MulticastStream {
    /// The group and port the RTP was sent to.
    pub address: SocketAddr,
    pub sources: BTreeSet<SocketAddr>,
    /// Hosts whose membership reports joined the group.
    pub members: BTreeSet<IpAddr>,
    pub rate: Option<Rate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RtpFlow {
    pub source: SocketAddr,
    pub destination: SocketAddr,
    pub rate: Option<Rate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub address: Ipv4Addr,
    pub members: BTreeSet<IpAddr>,
}

/// RTP rates, measured over the capture time between a flow's first and
/// last packets. Bits count RTP packets, header included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub packets_per_sec: f64,
    pub kbps: f64,
}

impl Discovery {
    pub fn new(link: Link) -> Self {
        Self {
            link,
            frames: 0,
            span: None,
            tcp: Connections::default(),
            udp: HashMap::new(),
            joins: BTreeMap::new(),
        }
    }

    /// Takes one captured frame and the time it was captured. Frames that
    /// do not parse, or carry nothing of interest, are counted and dropped.
    pub fn push(&mut self, at: Duration, frame: &[u8]) {
        self.frames += 1;
        self.span = Some(match self.span {
            Some((first, last)) => (first.min(at), last.max(at)),
            None => (at, at),
        });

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
                at,
                SocketAddr::new(source, tcp.source_port()),
                SocketAddr::new(destination, tcp.destination_port()),
                Segment {
                    seq: tcp.sequence_number(),
                    syn: tcp.syn(),
                    payload: tcp.payload(),
                },
            ),
            Some(TransportSlice::Udp(udp)) => self
                .udp
                .entry((
                    SocketAddr::new(source, udp.source_port()),
                    SocketAddr::new(destination, udp.destination_port()),
                ))
                .or_default()
                .packet(at, udp.payload()),
            Some(TransportSlice::Igmp(igmp)) => self.igmp(source, igmp),
            _ => {}
        }
    }

    /// Records the groups an IGMPv2 or IGMPv3 membership report joins.
    fn igmp(&mut self, member: IpAddr, igmp: &IgmpSlice) {
        let groups: Vec<Ipv4Addr> = match igmp {
            IgmpSlice::MembershipReportV2(report) => vec![report.group_address().octets.into()],
            IgmpSlice::MembershipReportV3(report) => report
                .group_records()
                .map_while(Result::ok)
                .filter(|record| joins(record.record_type(), record.num_of_sources()))
                .map(|record| record.multicast_address().into())
                .collect(),
            _ => return,
        };
        // 224.0.0.0/24 is link-local control traffic, never a stream.
        for group in groups
            .into_iter()
            .filter(|group| group.is_multicast() && group.octets()[..3] != [224, 0, 0])
        {
            let members = self.joins.entry(group).or_default();
            if !member.is_unspecified() {
                members.insert(member);
            }
        }
    }

    pub fn findings(&self) -> Findings {
        let mut flows: BTreeMap<(SocketAddr, SocketAddr), Traffic> = self
            .udp
            .iter()
            .filter_map(|(key, flow)| Some((*key, flow.rtp()?.traffic)))
            .collect();

        let mut rtsp: BTreeMap<String, RtspStream> = BTreeMap::new();
        for session in &self.tcp.sessions {
            let Some(url) = session.url() else {
                continue;
            };
            let mut media = session.media;
            let set_up: Vec<_> = flows
                .keys()
                .filter(|(from, to)| {
                    from.ip() == session.server.ip() && session.udp_destinations.contains(to)
                })
                .copied()
                .collect();
            for key in set_up {
                let Some(traffic) = flows.remove(&key) else {
                    continue;
                };
                match &mut media {
                    Some(media) => media.merge(traffic),
                    None => media = Some(traffic),
                }
            }
            let rate = media.and_then(|media| media.rate());

            let stream = rtsp.entry(url.to_owned()).or_insert_with(|| RtspStream {
                url: url.to_owned(),
                server: session.server,
                clients: BTreeSet::new(),
                auth_required: false,
                carrier: None,
                tracks: None,
                media: None,
            });
            stream.clients.insert(session.client.ip());
            stream.auth_required |= session.auth_required;
            stream.carrier = stream.carrier.or(session.carrier);
            stream.tracks = stream.tracks.or(session.tracks);
            if rate.is_some_and(|rate| stream.media.is_none_or(|best| rate.kbps > best.kbps)) {
                stream.media = rate;
            }
        }

        let mut groups: BTreeMap<SocketAddr, (BTreeSet<SocketAddr>, Traffic)> = BTreeMap::new();
        let mut unicast = Vec::new();
        for ((source, destination), traffic) in flows {
            if !destination.ip().is_multicast() {
                unicast.push(RtpFlow {
                    source,
                    destination,
                    rate: traffic.rate(),
                });
                continue;
            }
            match groups.get_mut(&destination) {
                Some((sources, total)) => {
                    sources.insert(source);
                    total.merge(traffic);
                }
                None => {
                    groups.insert(destination, (BTreeSet::from([source]), traffic));
                }
            }
        }
        let multicast: Vec<MulticastStream> = groups
            .into_iter()
            .map(|(address, (sources, traffic))| MulticastStream {
                address,
                sources,
                members: match address.ip() {
                    IpAddr::V4(group) => self.joins.get(&group).cloned().unwrap_or_default(),
                    IpAddr::V6(_) => BTreeSet::new(),
                },
                rate: traffic.rate(),
            })
            .collect();
        let silent_groups = self
            .joins
            .iter()
            .filter(|(group, _)| {
                !multicast
                    .iter()
                    .any(|stream| stream.address.ip() == IpAddr::V4(**group))
            })
            .map(|(group, members)| Group {
                address: *group,
                members: members.clone(),
            })
            .collect();

        Findings {
            frames: self.frames,
            span: self
                .span
                .map_or(Duration::ZERO, |(first, last)| last - first),
            rtsp: rtsp.into_values().collect(),
            multicast,
            unicast,
            silent_groups,
        }
    }
}

/// Whether an IGMPv3 group record (RFC 3376 §4.2.12) leaves the host a
/// member: an EXCLUDE mode, or an INCLUDE mode or new sources with at least
/// one source.
fn joins(record_type: ReportGroupRecordType, sources: u16) -> bool {
    match record_type {
        ReportGroupRecordType::MODE_IS_EXCLUDE | ReportGroupRecordType::CHANGE_TO_EXCLUDE_MODE => {
            true
        }
        ReportGroupRecordType::MODE_IS_INCLUDE
        | ReportGroupRecordType::CHANGE_TO_INCLUDE_MODE
        | ReportGroupRecordType::ALLOW_NEW_SOURCES => sources > 0,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
