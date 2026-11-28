//! [`Discovery`]: what captured frames show about streams worth monitoring.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use etherparse::IgmpSlice;
use etherparse::igmp::ReportGroupRecordType;

use crate::rtp::{self, Flow, Traffic};
use crate::wire::{Event, Link, Wire};

/// Accumulates what a capture's frames show: RTSP sessions, RTP flows over
/// UDP, and multicast group joins.
///
/// It is sans-I/O. Each frame comes with the time it was captured, which is
/// the only clock it uses.
#[derive(Debug)]
pub struct Discovery {
    wire: Wire,
    frames: u64,
    /// The earliest and latest frame times.
    span: Option<(Duration, Duration)>,
    udp: HashMap<(SocketAddr, SocketAddr), Flow>,
    /// The RTP each session's server interleaved, by session index.
    interleaved: HashMap<usize, Traffic>,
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
            wire: Wire::new(link),
            frames: 0,
            span: None,
            udp: HashMap::new(),
            interleaved: HashMap::new(),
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
        let Self {
            wire,
            udp,
            interleaved,
            joins,
            ..
        } = self;
        wire.push(frame, &mut |event| match event {
            Event::Udp { from, to, payload } => {
                udp.entry((from, to)).or_default().packet(at, payload);
            }
            Event::Interleaved {
                session, payload, ..
            } if rtp::is_media(payload) => match interleaved.get_mut(&session) {
                Some(traffic) => traffic.add(at, payload.len()),
                None => {
                    interleaved.insert(session, Traffic::new(at, payload.len()));
                }
            },
            Event::Igmp { member, report } => igmp(joins, member, report),
            _ => {}
        });
    }

    pub fn findings(&self) -> Findings {
        let mut flows: BTreeMap<(SocketAddr, SocketAddr), Traffic> = self
            .udp
            .iter()
            .filter_map(|(key, flow)| Some((*key, flow.rtp()?.traffic)))
            .collect();

        let mut rtsp: BTreeMap<String, RtspStream> = BTreeMap::new();
        for (index, session) in self.wire.sessions().iter().enumerate() {
            let Some(url) = session.url() else {
                continue;
            };
            let mut media = self.interleaved.get(&index).copied();
            let destinations: Vec<SocketAddr> = session.udp_destinations().collect();
            let set_up: Vec<_> = flows
                .keys()
                .filter(|(from, to)| from.ip() == session.server.ip() && destinations.contains(to))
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
            stream.carrier = stream.carrier.or(session.carrier());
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

/// Records the groups an IGMPv2 or IGMPv3 membership report joins.
fn igmp(joins: &mut BTreeMap<Ipv4Addr, BTreeSet<IpAddr>>, member: IpAddr, report: &IgmpSlice) {
    let groups: Vec<Ipv4Addr> = match report {
        IgmpSlice::MembershipReportV2(report) => vec![report.group_address().octets.into()],
        IgmpSlice::MembershipReportV3(report) => report
            .group_records()
            .map_while(Result::ok)
            .filter(|record| joined(record.record_type(), record.num_of_sources()))
            .map(|record| record.multicast_address().into())
            .collect(),
        _ => return,
    };
    // 224.0.0.0/24 is link-local control traffic, never a stream.
    for group in groups
        .into_iter()
        .filter(|group| group.is_multicast() && group.octets()[..3] != [224, 0, 0])
    {
        let members = joins.entry(group).or_default();
        if !member.is_unspecified() {
            members.insert(member);
        }
    }
}

/// Whether an IGMPv3 group record (RFC 3376 §4.2.12) leaves the host a
/// member: an EXCLUDE mode, or an INCLUDE mode or new sources with at least
/// one source.
fn joined(record_type: ReportGroupRecordType, sources: u16) -> bool {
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
