use etherparse::igmp::{GroupAddress, MembershipReportV2Type, MembershipReportV3Header};
use etherparse::{IgmpType, IpHeaders, PacketBuilder, PacketBuilderStep};

use super::*;

const START: Duration = Duration::from_secs(1_764_300_000);
const VIDEO_SDP: &str = "v=0\r\no=- 0 0 IN IP4 10.0.0.20\r\ns=live\r\nt=0 0\r\na=control:*\r\n\
                         m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\n";
const VIDEO_AUDIO_SDP: &str = "v=0\r\ns=live\r\nt=0 0\r\n\
                               m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
                               m=audio 0 RTP/AVP 0\r\n";

/// IGMPv3 group record types (RFC 3376 §4.2.12).
const CHANGE_TO_EXCLUDE: u8 = 4;
const CHANGE_TO_INCLUDE: u8 = 3;
const MODE_IS_EXCLUDE: u8 = 2;

fn addr(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn ip_step(from: IpAddr, to: IpAddr) -> PacketBuilderStep<IpHeaders> {
    let link = PacketBuilder::ethernet2([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
    match (from, to) {
        (IpAddr::V4(from), IpAddr::V4(to)) => link.ipv4(from.octets(), to.octets(), 64),
        (IpAddr::V6(from), IpAddr::V6(to)) => link.ipv6(from.octets(), to.octets(), 64),
        _ => panic!("{from} and {to} are of different families"),
    }
}

fn tcp_frame(from: SocketAddr, to: SocketAddr, seq: u32, syn: bool, payload: &[u8]) -> Vec<u8> {
    let step = ip_step(from.ip(), to.ip()).tcp(from.port(), to.port(), seq, 64_000);
    let step = if syn { step.syn() } else { step.ack(1) };
    let mut frame = Vec::new();
    step.write(&mut frame, payload).unwrap();
    frame
}

fn udp_frame(from: SocketAddr, to: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::new();
    ip_step(from.ip(), to.ip())
        .udp(from.port(), to.port())
        .write(&mut frame, payload)
        .unwrap();
    frame
}

fn igmp_frame(member: &str, igmp: IgmpType, payload: &[u8]) -> Vec<u8> {
    let member: Ipv4Addr = member.parse().unwrap();
    let mut frame = Vec::new();
    PacketBuilder::ethernet2([2, 0, 0, 0, 0, 1], [1, 0, 0x5e, 0, 0, 0x16])
        .ipv4(member.octets(), [224, 0, 0, 22], 1)
        .igmp(igmp)
        .write(&mut frame, payload)
        .unwrap();
    frame
}

/// An IGMPv3 membership report with one group record per `(type, group,
/// sources)`.
fn igmp_v3(member: &str, records: &[(u8, &str, u16)]) -> Vec<u8> {
    let mut payload = Vec::new();
    for &(record_type, group, sources) in records {
        let group: Ipv4Addr = group.parse().unwrap();
        payload.extend([record_type, 0]);
        payload.extend(sources.to_be_bytes());
        payload.extend(group.octets());
        for _ in 0..sources {
            payload.extend([10, 0, 0, 31]);
        }
    }
    let header = MembershipReportV3Header {
        flags: [0, 0],
        num_of_records: records.len() as u16,
    };
    igmp_frame(member, IgmpType::MembershipReportV3(header), &payload)
}

fn igmp_v2(member: &str, group: &str) -> Vec<u8> {
    let group: Ipv4Addr = group.parse().unwrap();
    let report = MembershipReportV2Type {
        group_address: GroupAddress::new(group.octets()),
    };
    igmp_frame(member, IgmpType::MembershipReportV2(report), &[])
}

/// An RTP packet of `ssrc` with `payload` bytes after the 12-byte header.
fn rtp(ssrc: u32, sequence: u16, payload: usize) -> Vec<u8> {
    let mut packet = vec![0x80, 96];
    packet.extend(sequence.to_be_bytes());
    packet.extend((u32::from(sequence) * 3600).to_be_bytes());
    packet.extend(ssrc.to_be_bytes());
    packet.resize(12 + payload, 0xab);
    packet
}

fn interleaved(channel: u8, packet: &[u8]) -> Vec<u8> {
    let mut frame = vec![b'$', channel];
    frame.extend((packet.len() as u16).to_be_bytes());
    frame.extend(packet);
    frame
}

fn request(line: &str, cseq: u32, headers: &str) -> Vec<u8> {
    format!("{line} RTSP/1.0\r\nCSeq: {cseq}\r\n{headers}\r\n").into_bytes()
}

fn response(cseq: u32, status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!(
        "RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Rounded `(packets/s, kbps)`.
fn rounded(rate: Option<Rate>) -> Option<(u64, u64)> {
    rate.map(|rate| {
        (
            rate.packets_per_sec.round() as u64,
            rate.kbps.round() as u64,
        )
    })
}

/// A capture being built: frames pushed with increasing timestamps.
struct Feed {
    discovery: Discovery,
    at: Duration,
}

impl Feed {
    fn new() -> Self {
        Self {
            discovery: Discovery::new(Link::Ethernet),
            at: START,
        }
    }

    fn frames(&mut self, frames: impl IntoIterator<Item = Vec<u8>>) {
        self.every(Duration::from_millis(1), frames);
    }

    fn every(&mut self, gap: Duration, frames: impl IntoIterator<Item = Vec<u8>>) {
        for frame in frames {
            self.at += gap;
            self.discovery.push(self.at, &frame);
        }
    }
}

#[derive(Clone, Copy)]
enum Side {
    Client,
    Server,
}

/// Both directions of a TCP connection, tracking sequence numbers. The
/// server's start near `u32::MAX`, so its bytes cross the wraparound.
struct Connection {
    client: SocketAddr,
    server: SocketAddr,
    next: [u32; 2],
}

impl Connection {
    fn new(client: &str, server: &str) -> Self {
        Self {
            client: addr(client),
            server: addr(server),
            next: [1_000, u32::MAX - 60],
        }
    }

    fn handshake(&mut self) -> Vec<Vec<u8>> {
        let frames = vec![
            tcp_frame(self.client, self.server, self.next[0], true, b""),
            tcp_frame(self.server, self.client, self.next[1], true, b""),
        ];
        self.next = self.next.map(|seq| seq.wrapping_add(1));
        frames
    }

    /// The segments that carry `bytes` from `side`, cut before each offset
    /// in `cuts`, in sending order.
    fn send(&mut self, side: Side, bytes: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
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
}

#[test]
fn reads_an_rtsp_exchange_split_across_segments_and_out_of_order() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("10.0.0.9:50000", "10.0.0.20:554");
    feed.frames(tcp.handshake());

    let describe = request(
        "DESCRIBE rtsp://10.0.0.20/live",
        2,
        "Accept: application/sdp\r\n",
    );
    feed.frames(tcp.send(Side::Client, &describe, &[30]).into_iter().rev());
    let sdp_headers = "Content-Type: application/sdp\r\nContent-Base: rtsp://10.0.0.20/live/\r\n";
    feed.frames(tcp.send(
        Side::Server,
        &response(2, "200 OK", sdp_headers, VIDEO_SDP),
        &[30, 120],
    ));

    let transport = "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";
    let setup = tcp.send(
        Side::Client,
        &request("SETUP rtsp://10.0.0.20/live/trackID=0", 3, transport),
        &[10, 45],
    );
    feed.frames([2, 0, 1].map(|index| setup[index].clone()));
    feed.frames(tcp.send(
        Side::Server,
        &response(3, "200 OK", &format!("Session: 1234\r\n{transport}"), ""),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Client,
        &request("PLAY rtsp://10.0.0.20/live/", 4, "Session: 1234\r\n"),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(4, "200 OK", "Session: 1234\r\n", ""),
        &[],
    ));

    let media: Vec<_> = (0..50)
        .flat_map(|sequence| tcp.send(Side::Server, &interleaved(0, &rtp(7, sequence, 188)), &[]))
        .collect();
    feed.every(Duration::from_millis(40), media);

    let findings = feed.discovery.findings();
    let [stream] = findings.rtsp.as_slice() else {
        panic!("expected one stream, got {:?}", findings.rtsp);
    };
    assert_eq!(stream.url, "rtsp://10.0.0.20/live");
    assert_eq!(stream.server, addr("10.0.0.20:554"));
    assert_eq!(stream.clients, BTreeSet::from([ip("10.0.0.9")]));
    assert!(!stream.auth_required);
    assert_eq!(stream.carrier, Some(Carrier::Tcp));
    assert_eq!(stream.tracks, Some(1));
    // 25 packets of 200 bytes a second.
    assert_eq!(rounded(stream.media), Some((25, 40)));
    assert!(findings.unicast.is_empty() && findings.multicast.is_empty());
}

#[test]
fn a_401_marks_the_stream_as_needing_credentials() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("10.0.0.9:50002", "10.0.0.21:554");
    feed.frames(tcp.send(
        Side::Client,
        &request("DESCRIBE rtsp://10.0.0.21/main", 1, ""),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(
            1,
            "401 Unauthorized",
            "WWW-Authenticate: Digest realm=\"cam\", nonce=\"abc\"\r\n",
            "",
        ),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Client,
        &request(
            "DESCRIBE rtsp://10.0.0.21/main",
            2,
            "Authorization: Digest username=\"admin\", response=\"0f\"\r\n",
        ),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(
            2,
            "200 OK",
            "Content-Type: application/sdp\r\n",
            VIDEO_AUDIO_SDP,
        ),
        &[],
    ));

    let findings = feed.discovery.findings();
    let [stream] = findings.rtsp.as_slice() else {
        panic!("expected one stream, got {:?}", findings.rtsp);
    };
    assert_eq!(stream.url, "rtsp://10.0.0.21/main");
    assert!(stream.auth_required);
    assert_eq!(stream.tracks, Some(2));
    assert_eq!(stream.media, None);
}

#[test]
fn finds_an_rtsp_server_on_any_port() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("10.0.0.9:50004", "10.0.0.22:7447");
    feed.frames(tcp.handshake());
    feed.frames(tcp.send(
        Side::Client,
        &request("OPTIONS rtsp://10.0.0.22:7447/cam1", 1, ""),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(1, "200 OK", "Public: DESCRIBE, SETUP, PLAY\r\n", ""),
        &[],
    ));

    let findings = feed.discovery.findings();
    let urls: Vec<_> = findings
        .rtsp
        .iter()
        .map(|stream| (stream.url.as_str(), stream.server))
        .collect();
    assert_eq!(
        urls,
        [("rtsp://10.0.0.22:7447/cam1", addr("10.0.0.22:7447"))]
    );
}

#[test]
fn rtp_over_udp_set_up_by_rtsp_belongs_to_its_session() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("10.0.0.9:50006", "10.0.0.23:554");
    feed.frames(tcp.handshake());
    feed.frames(tcp.send(
        Side::Client,
        &request(
            "SETUP rtsp://10.0.0.23/live/track1",
            3,
            "Transport: RTP/AVP;unicast;client_port=5000-5001\r\n",
        ),
        &[],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(
            3,
            "200 OK",
            "Session: 9\r\nTransport: RTP/AVP;unicast;client_port=5000-5001;server_port=6970-6971\r\n",
            "",
        ),
        &[],
    ));
    let (server, client) = (addr("10.0.0.23:6970"), addr("10.0.0.9:5000"));
    feed.every(
        Duration::from_millis(5),
        (0..40).map(|sequence| udp_frame(server, client, &rtp(9, sequence, 1000))),
    );

    let findings = feed.discovery.findings();
    let [stream] = findings.rtsp.as_slice() else {
        panic!("expected one stream, got {:?}", findings.rtsp);
    };
    assert_eq!(stream.url, "rtsp://10.0.0.23/live/track1");
    assert_eq!(stream.carrier, Some(Carrier::Udp));
    // 200 packets of 1012 bytes a second.
    assert_eq!(rounded(stream.media), Some((200, 1619)));
    assert!(findings.unicast.is_empty(), "{:?}", findings.unicast);
}

#[test]
fn joins_a_session_that_was_already_playing() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("10.0.0.9:50008", "10.0.0.24:554");
    // Media before the client is known, and a segment starting mid-frame,
    // are passed over.
    feed.frames(tcp.send(Side::Server, &interleaved(0, &rtp(5, 0, 188)), &[]));
    feed.frames(tcp.send(
        Side::Client,
        &request(
            "GET_PARAMETER rtsp://10.0.0.24/live/",
            40,
            "Session: 77\r\n",
        ),
        &[],
    ));
    feed.frames(
        tcp.send(Side::Server, &interleaved(0, &rtp(5, 1, 188)), &[100])
            .split_off(1),
    );
    let media: Vec<_> = (2..52)
        .flat_map(|sequence| tcp.send(Side::Server, &interleaved(0, &rtp(5, sequence, 188)), &[]))
        .collect();
    feed.every(Duration::from_millis(40), media);

    let findings = feed.discovery.findings();
    let [stream] = findings.rtsp.as_slice() else {
        panic!("expected one stream, got {:?}", findings.rtsp);
    };
    assert_eq!(stream.url, "rtsp://10.0.0.24/live/");
    assert_eq!((stream.carrier, stream.tracks), (None, None));
    assert_eq!(rounded(stream.media), Some((25, 40)));
}

#[test]
fn multicast_rtp_is_matched_to_the_hosts_that_joined_its_group() {
    let mut feed = Feed::new();
    feed.frames([
        igmp_v3(
            "10.0.0.9",
            &[
                (CHANGE_TO_EXCLUDE, "239.1.1.1", 0),
                (CHANGE_TO_INCLUDE, "239.1.1.2", 0),
                (MODE_IS_EXCLUDE, "239.1.1.9", 0),
            ],
        ),
        igmp_v2("10.0.0.10", "239.1.1.1"),
        igmp_v2("10.0.0.10", "224.0.0.251"),
    ]);
    let (camera, group) = (addr("10.0.0.31:40000"), addr("239.1.1.1:5004"));
    feed.every(
        Duration::from_millis(5),
        (0..100).map(|sequence| udp_frame(camera, group, &rtp(31, sequence, 1000))),
    );

    let findings = feed.discovery.findings();
    let [stream] = findings.multicast.as_slice() else {
        panic!("expected one group, got {:?}", findings.multicast);
    };
    assert_eq!(stream.address, group);
    assert_eq!(stream.sources, BTreeSet::from([camera]));
    assert_eq!(
        stream.members,
        BTreeSet::from([ip("10.0.0.9"), ip("10.0.0.10")])
    );
    assert_eq!(rounded(stream.rate), Some((200, 1619)));
    assert_eq!(
        findings.silent_groups,
        [Group {
            address: "239.1.1.9".parse().unwrap(),
            members: BTreeSet::from([ip("10.0.0.9")]),
        }]
    );
    assert!(findings.unicast.is_empty() && findings.rtsp.is_empty());
}

#[test]
fn unicast_rtp_is_reported_with_its_rates() {
    let mut feed = Feed::new();
    let (sender, receiver) = (addr("10.0.0.7:40000"), addr("10.0.0.9:5004"));
    // Every tenth packet lost: still mostly one step at a time.
    feed.every(
        Duration::from_millis(10),
        (0..60)
            .filter(|sequence| sequence % 10 != 9)
            .map(|sequence| udp_frame(sender, receiver, &rtp(3, sequence, 500))),
    );

    let findings = feed.discovery.findings();
    let [flow] = findings.unicast.as_slice() else {
        panic!("expected one flow, got {:?}", findings.unicast);
    };
    assert_eq!((flow.source, flow.destination), (sender, receiver));
    assert!(flow.rate.is_some());
    assert!(findings.multicast.is_empty() && findings.rtsp.is_empty());
}

#[test]
fn finds_rtsp_and_multicast_rtp_over_ipv6() {
    let mut feed = Feed::new();
    let mut tcp = Connection::new("[fd00::9]:50010", "[fd00::20]:554");
    feed.frames(tcp.handshake());
    feed.frames(tcp.send(
        Side::Client,
        &request("DESCRIBE rtsp://[fd00::20]/live", 2, ""),
        &[12],
    ));
    feed.frames(tcp.send(
        Side::Server,
        &response(2, "200 OK", "Content-Type: application/sdp\r\n", VIDEO_SDP),
        &[],
    ));
    let (camera, group) = (addr("[fd00::31]:40000"), addr("[ff3e::1]:5004"));
    feed.every(
        Duration::from_millis(5),
        (0..30).map(|sequence| udp_frame(camera, group, &rtp(31, sequence, 1000))),
    );

    let findings = feed.discovery.findings();
    let rtsp: Vec<_> = findings
        .rtsp
        .iter()
        .map(|stream| (stream.url.as_str(), stream.tracks))
        .collect();
    assert_eq!(rtsp, [("rtsp://[fd00::20]/live", Some(1))]);
    assert_eq!(findings.rtsp[0].clients, BTreeSet::from([ip("fd00::9")]));
    let groups: Vec<_> = findings
        .multicast
        .iter()
        .map(|stream| stream.address)
        .collect();
    assert_eq!(groups, [group]);
}

#[test]
fn noise_is_not_reported() {
    let mut feed = Feed::new();
    let mut frames = Vec::new();

    let (resolver, dns) = (addr("10.0.0.9:53001"), addr("10.0.0.1:53"));
    for id in 0..30u16 {
        let mut query = id.to_be_bytes().to_vec();
        query.extend(
            b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x03cam\x05local\x00\x00\x01\x00\x01",
        );
        frames.push(udp_frame(resolver, dns, &query));
        frames.push(udp_frame(dns, resolver, &query));
    }

    let mut state = 0x2545_f491_u32;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for _ in 0..100 {
        let datagram: Vec<u8> = (0..64).map(|_| random() as u8).collect();
        frames.push(udp_frame(
            addr("10.0.0.50:9999"),
            addr("10.0.0.51:9999"),
            &datagram,
        ));
    }

    for sequence in 0..100 {
        frames.push(udp_frame(
            addr("10.0.0.60:6000"),
            addr("10.0.0.61:6000"),
            &rtp(random(), sequence, 100),
        ));
    }

    for _ in 0..30 {
        let mut sender_report = vec![0x80, 200, 0, 6];
        sender_report.resize(28, 0);
        frames.push(udp_frame(
            addr("10.0.0.7:40001"),
            addr("10.0.0.9:5005"),
            &sender_report,
        ));
    }

    let mut http = Connection::new("10.0.0.9:50100", "10.0.0.20:80");
    frames.extend(http.handshake());
    frames.extend(http.send(
        Side::Client,
        b"GET /live HTTP/1.1\r\nHost: cam\r\n\r\n",
        &[],
    ));
    frames.extend(http.send(
        Side::Server,
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        &[],
    ));
    frames.extend(http.send(Side::Client, b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n", &[]));

    let count = frames.len() as u64;
    feed.frames(frames);

    let findings = feed.discovery.findings();
    assert!(findings.is_empty(), "{findings:?}");
    assert_eq!(findings.frames, count);
}

#[test]
fn counts_every_frame_and_the_time_they_span() {
    let mut discovery = Discovery::new(Link::RawIp);
    discovery.push(START + Duration::from_secs(3), b"not a packet");
    discovery.push(START, &[]);
    discovery.push(START + Duration::from_millis(1500), &[0x45]);
    let findings = discovery.findings();
    assert_eq!(
        (findings.frames, findings.span),
        (3, Duration::from_secs(3))
    );
    assert!(findings.is_empty());
}
