#!/usr/bin/env python3
"""Write a classic pcap file of synthetic camera-network traffic, to drive `maek sense --read`.

Verification fixture only. Every frame is Ethernet with valid IPv4, IPv6, TCP, UDP
and IGMP checksums, so Wireshark and tcpdump read the file too. The output is
deterministic: the same arguments always write the same bytes.

The capture holds, over about 3 s:

  rtsp-tcp     10.0.0.9 plays rtsp://10.0.0.20/live: a DESCRIBE split in two
               segments sent out of order, a 401, an authorized DESCRIBE (1 track),
               SETUP interleaved=0-1, PLAY, then RTP interleaved at 200 packets/s of
               1012 bytes (1619.2 kbps).
  rtsp-udp     10.0.0.9 plays rtsp://10.0.0.21:8554/main on a non-standard port:
               DESCRIBE (2 tracks), SETUP with client_port=5000-5001, PLAY, then RTP
               over UDP from port 6970 at 100 packets/s of 512 bytes (409.6 kbps).
  rtsp-ipv6    [fd00::9] plays rtsp://[fd00::22]/stream1 (1 track), RTP interleaved at
               50 packets/s of 212 bytes (84.8 kbps).
  multicast    10.0.0.9 joins 239.1.1.1 with IGMPv3; 10.0.0.31:40000 sends RTP to
               239.1.1.1:5004 at 200 packets/s of 1012 bytes.
  unicast      10.0.0.7:40000 sends RTP to 10.0.0.9:5004 at 100 packets/s of 172 bytes.
  silent       10.0.0.10 joins 239.1.1.9 with IGMPv2; nothing is sent to it.
  noise        DNS, random UDP, RTP headers whose SSRC changes every packet, RTCP
               alone, HTTP on port 80, and an IGMPv2 join of 224.0.0.251 (mDNS).

--noise-only writes the noise alone, in which maek must find nothing.

--measure writes, instead, streams to measure with `maek --capture-file`. Every
session but the late one begins in the 100 ms before START, and media starts at
START, a whole second, so each whole second from START holds whole numbers of
packets. RTP timestamps advance with the packets, so jitter is 0.

  lossy        10.0.0.9 plays rtsp://10.0.0.40/live (1 video track), RTP interleaved
               at 200 packets/s of 1012 bytes for 6 s, every 20th missing (sequence
               numbers 10, 30, 50, ...), a frame every 8 packets.
  udp          10.0.0.9 plays rtsp://10.0.0.41:8554/main: SETUP of the audio track
               first (client_port=5002-5003), then of the video track (5000-5001).
               Video over UDP from port 6970 at 100 packets/s of 512 bytes, a frame
               every 4; audio from 6972 at 50 packets/s of 172 bytes. 6 s.
  group        10.0.0.9 joins 239.1.1.2; 10.0.0.42:40000 sends RTP to 239.1.1.2:5004
               at 200 packets/s of 1012 bytes, through START + 6 s, whose packet ends
               the capture.
  late         10.0.0.43 has been sending rtsp://10.0.0.43/live to 10.0.0.9 since
               before the capture: RTP interleaved at 50 packets/s of 212 bytes, and
               no DESCRIBE, SETUP or PLAY. The client's first request is a
               GET_PARAMETER of rtsp://10.0.0.43/live/ at START + 2.51 s.
  stops        10.0.0.9 plays rtsp://10.0.0.44/live (1 video track), RTP interleaved at
               100 packets/s of 512 bytes, a frame every 4, for 3 s, then nothing.
  tls          10.0.0.9 talks TLS to 10.0.0.45:322, as an rtsps:// client would.
  paths        10.0.0.9 plays rtsp://10.0.0.46/main (100 packets/s of 1012 bytes, a
               frame every 4) and rtsp://10.0.0.46/sub (50 packets/s of 312 bytes, a
               frame every 2) from one server, each on its own connection.
  unicast and noise, as above.
"""

import argparse
import random
import struct
import sys
from ipaddress import IPv4Address, IPv6Address, ip_address

START_US = 1_764_300_000 * 1_000_000

SDP_ONE = ("v=0\r\no=- 0 0 IN IP4 {host}\r\ns=live\r\nt=0 0\r\na=control:*\r\n"
           "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\n")
SDP_TWO = ("v=0\r\no=- 0 0 IN IP4 10.0.0.21\r\ns=main\r\nt=0 0\r\na=control:*\r\n"
           "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:track1\r\n"
           "m=audio 0 RTP/AVP 0\r\na=control:track2\r\n")
SDP_AV = ("v=0\r\no=- 0 0 IN IP4 {host}\r\ns=main\r\nt=0 0\r\na=control:*\r\n"
          "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:track1\r\n"
          "m=audio 0 RTP/AVP 0\r\na=control:track2\r\n")


def checksum(data: bytes) -> int:
    if len(data) % 2:
        data += b"\0"
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def mac(address) -> bytes:
    if address.is_multicast and address.version == 4:
        return bytes([0x01, 0x00, 0x5E]) + (int(address) & 0x7FFFFF).to_bytes(3, "big")
    if address.is_multicast:
        return b"\x33\x33" + address.packed[-4:]
    return b"\x02\x00" + address.packed[-4:]


class Frames:
    """Frames with capture times, written in time order."""

    def __init__(self):
        self.frames = []
        self.ip_id = 0

    def add(self, at_us: int, src, dst, protocol: int, payload: bytes, options: bytes = b"", ttl: int = 64):
        if src.version == 4:
            self.ip_id = (self.ip_id + 1) & 0xFFFF
            ihl = 5 + len(options) // 4
            header = struct.pack("!BBHHHBBH4s4s", 0x40 | ihl, 0, ihl * 4 + len(payload), self.ip_id, 0x4000,
                                 ttl, protocol, 0, src.packed, dst.packed) + options
            header = header[:10] + struct.pack("!H", checksum(header)) + header[12:]
            ethertype = 0x0800
        else:
            header = struct.pack("!IHBB16s16s", 0x60000000, len(payload), protocol, ttl, src.packed, dst.packed)
            ethertype = 0x86DD
        frame = mac(dst) + mac(src) + struct.pack("!H", ethertype) + header + payload
        self.frames.append((at_us, len(self.frames), frame))

    def pseudo(self, src, dst, protocol: int, length: int) -> bytes:
        if src.version == 4:
            return src.packed + dst.packed + struct.pack("!BBH", 0, protocol, length)
        return src.packed + dst.packed + struct.pack("!IxxxB", length, protocol)

    def udp(self, at_us: int, src: str, sport: int, dst: str, dport: int, payload: bytes):
        src, dst = ip_address(src), ip_address(dst)
        segment = struct.pack("!HHHH", sport, dport, 8 + len(payload), 0) + payload
        value = checksum(self.pseudo(src, dst, 17, len(segment)) + segment) or 0xFFFF
        self.add(at_us, src, dst, 17, segment[:6] + struct.pack("!H", value) + segment[8:])

    def tcp(self, at_us: int, src, sport: int, dst, dport: int, seq: int, flags: int, payload: bytes):
        segment = struct.pack("!HHIIBBHHH", sport, dport, seq & 0xFFFFFFFF, 1, 5 << 4, flags, 65535, 0, 0) + payload
        value = checksum(self.pseudo(src, dst, 6, len(segment)) + segment)
        self.add(at_us, src, dst, 6, segment[:16] + struct.pack("!H", value) + segment[18:])

    def igmp(self, at_us: int, member: str, message: bytes):
        message = message[:2] + struct.pack("!H", checksum(message)) + message[4:]
        router_alert = b"\x94\x04\x00\x00"
        group = "224.0.0.22" if message[0] == 0x22 else str(IPv4Address(message[4:8]))
        self.add(at_us, ip_address(member), ip_address(group), 2, message, router_alert, ttl=1)

    def write(self, out):
        out.write(struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 1))
        for at_us, _, frame in sorted(self.frames):
            out.write(struct.pack("<IIII", at_us // 1_000_000, at_us % 1_000_000, len(frame), len(frame)))
            out.write(frame)


class Connection:
    """Both directions of one TCP connection, from client to server."""

    def __init__(self, frames: Frames, client: str, cport: int, server: str, sport: int):
        self.frames = frames
        self.ends = {"client": (ip_address(client), cport), "server": (ip_address(server), sport)}
        self.next = {"client": 1000, "server": 0xFFFFFFFF - 60}

    def handshake(self, at_us: int):
        for side, flags in (("client", 0x02), ("server", 0x12)):
            self.segment(at_us, side, self.next[side], flags, b"")
            self.next[side] += 1
            at_us += 200

    def segment(self, at_us: int, side: str, seq: int, flags: int, payload: bytes):
        (src, sport), (dst, dport) = (self.ends[side], self.ends["server" if side == "client" else "client"])
        self.frames.tcp(at_us, src, sport, dst, dport, seq, flags, payload)

    def pieces(self, side: str, data: bytes, cuts=()):
        """The (seq, bytes) of the segments carrying data, cut before each offset."""
        out, start = [], 0
        for end in list(cuts) + [len(data)]:
            out.append((self.next[side], data[start:end]))
            self.next[side] += end - start
            start = end
        return out

    def send(self, at_us: int, side: str, data: bytes, cuts=(), order=None):
        pieces = self.pieces(side, data, cuts)
        for index in order or range(len(pieces)):
            seq, payload = pieces[index]
            self.segment(at_us, side, seq, 0x18, payload)
            at_us += 100


def request(line: str, cseq: int, headers: str = "") -> bytes:
    return f"{line} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: nvr\r\n{headers}\r\n".encode()


def response(cseq: int, status: str, headers: str = "", body: str = "") -> bytes:
    return f"RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n{headers}Content-Length: {len(body)}\r\n\r\n{body}".encode()


def rtp(ssrc: int, sequence: int, payload: int, pt: int = 96, step: int = 3600, marker: bool = False) -> bytes:
    """RTP whose timestamp advances `step` clock ticks per sequence number."""
    return struct.pack("!BBHII", 0x80, pt | (0x80 if marker else 0), sequence & 0xFFFF,
                       (sequence * step) & 0xFFFFFFFF, ssrc) + b"\xab" * payload


def interleaved(channel: int, packet: bytes) -> bytes:
    return struct.pack("!cBH", b"$", channel, len(packet)) + packet


def rtsp_tcp(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 50000, "10.0.0.20", 554)
    tcp.handshake(START_US + 10_000)
    tcp.send(START_US + 11_000, "client", request("DESCRIBE rtsp://10.0.0.20/live", 2, "Accept: application/sdp\r\n"),
             cuts=[24], order=[1, 0])
    tcp.send(START_US + 12_000, "server", response(2, "401 Unauthorized",
                                                     'WWW-Authenticate: Digest realm="cam", nonce="5e1f"\r\n'))
    tcp.send(START_US + 13_000, "client", request(
        "DESCRIBE rtsp://10.0.0.20/live", 3,
        'Accept: application/sdp\r\nAuthorization: Digest username="admin", realm="cam", nonce="5e1f", '
        'uri="rtsp://10.0.0.20/live", response="6629fae49393a05397450978507c4ef1"\r\n'))
    tcp.send(START_US + 14_000, "server", response(
        3, "200 OK", "Content-Type: application/sdp\r\nContent-Base: rtsp://10.0.0.20/live/\r\n",
        SDP_ONE.format(host="10.0.0.20")), cuts=[60, 200])
    tcp.send(START_US + 15_000, "client", request("SETUP rtsp://10.0.0.20/live/trackID=0", 4,
                                                  "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"))
    tcp.send(START_US + 16_000, "server", response(4, "200 OK", "Session: 4f1a;timeout=60\r\n"
                                                    "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;ssrc=6D61656B\r\n"))
    tcp.send(START_US + 17_000, "client", request("PLAY rtsp://10.0.0.20/live/", 5, "Session: 4f1a\r\n"))
    tcp.send(START_US + 18_000, "server", response(5, "200 OK", "Session: 4f1a\r\n"))
    for sequence in range(600):
        tcp.send(START_US + 20_000 + sequence * 5_000, "server", interleaved(0, rtp(0x6D61656B, sequence, 1000)))


def rtsp_udp(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 50002, "10.0.0.21", 8554)
    tcp.handshake(START_US + 30_000)
    tcp.send(START_US + 31_000, "client", request("DESCRIBE rtsp://10.0.0.21:8554/main", 1))
    tcp.send(START_US + 32_000, "server", response(1, "200 OK", "Content-Type: application/sdp\r\n", SDP_TWO))
    tcp.send(START_US + 33_000, "client", request("SETUP rtsp://10.0.0.21:8554/main/track1", 2,
                                                  "Transport: RTP/AVP;unicast;client_port=5000-5001\r\n"))
    tcp.send(START_US + 34_000, "server", response(
        2, "200 OK", "Session: 77\r\nTransport: RTP/AVP;unicast;client_port=5000-5001;server_port=6970-6971\r\n"))
    tcp.send(START_US + 35_000, "client", request("PLAY rtsp://10.0.0.21:8554/main", 3, "Session: 77\r\n"))
    tcp.send(START_US + 36_000, "server", response(3, "200 OK", "Session: 77\r\n"))
    for sequence in range(300):
        frames.udp(START_US + 40_000 + sequence * 10_000, "10.0.0.21", 6970, "10.0.0.9", 5000,
                   rtp(0x21, sequence, 500))


def rtsp_ipv6(frames: Frames):
    tcp = Connection(frames, "fd00::9", 50004, "fd00::22", 554)
    tcp.handshake(START_US + 50_000)
    tcp.send(START_US + 51_000, "client", request("DESCRIBE rtsp://[fd00::22]/stream1", 1))
    tcp.send(START_US + 52_000, "server", response(1, "200 OK", "Content-Type: application/sdp\r\n",
                                                    SDP_ONE.format(host="fd00::22")))
    tcp.send(START_US + 53_000, "client", request("SETUP rtsp://[fd00::22]/stream1/trackID=0", 2,
                                                  "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"))
    tcp.send(START_US + 54_000, "server", response(2, "200 OK", "Session: 6\r\n"
                                                    "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"))
    tcp.send(START_US + 55_000, "client", request("PLAY rtsp://[fd00::22]/stream1", 3, "Session: 6\r\n"))
    tcp.send(START_US + 56_000, "server", response(3, "200 OK", "Session: 6\r\n"))
    for sequence in range(150):
        tcp.send(START_US + 60_000 + sequence * 20_000, "server", interleaved(0, rtp(0x22, sequence, 200)))


def multicast(frames: Frames):
    record = struct.pack("!BBH4s", 4, 0, 0, IPv4Address("239.1.1.1").packed)
    frames.igmp(START_US + 5_000, "10.0.0.9", struct.pack("!BBHHH", 0x22, 0, 0, 0, 1) + record)
    for sequence in range(600):
        frames.udp(START_US + 7_000 + sequence * 5_000, "10.0.0.31", 40000, "239.1.1.1", 5004,
                   rtp(0x31, sequence, 1000))


def unicast(frames: Frames):
    for sequence in range(300):
        frames.udp(START_US + 8_000 + sequence * 10_000, "10.0.0.7", 40000, "10.0.0.9", 5004,
                   rtp(0x07, sequence, 160, pt=0))


def silent(frames: Frames):
    frames.igmp(START_US + 6_000, "10.0.0.10", struct.pack("!BBH4s", 0x16, 0, 0, IPv4Address("239.1.1.9").packed))


def noise(frames: Frames):
    rng = random.Random(7)
    frames.igmp(START_US + 1_000, "10.0.0.9", struct.pack("!BBH4s", 0x16, 0, 0, IPv4Address("224.0.0.251").packed))
    for index in range(40):
        query = struct.pack("!HHHHHH", index, 0x0100, 1, 0, 0, 0) + b"\x03cam\x05local\x00\x00\x01\x00\x01"
        frames.udp(START_US + 2_000 + index * 70_000, "10.0.0.9", 53001 + index, "10.0.0.1", 53, query)
        frames.udp(START_US + 2_500 + index * 70_000, "10.0.0.1", 53, "10.0.0.9", 53001 + index, query)
    for index in range(200):
        datagram = bytes(rng.randrange(256) for _ in range(rng.randrange(20, 400)))
        frames.udp(START_US + 3_000 + index * 13_000, "10.0.0.50", 9999, "10.0.0.51", 9999, datagram)
    for index in range(200):
        frames.udp(START_US + 4_000 + index * 13_000, "10.0.0.60", 6000, "10.0.0.61", 6000,
                   rtp(rng.getrandbits(32), index, 100))
    for index in range(30):
        sender_report = struct.pack("!BBHI", 0x80, 200, 6, 0x07) + bytes(20)
        frames.udp(START_US + 9_000 + index * 100_000, "10.0.0.7", 40001, "10.0.0.9", 5005, sender_report)
    http = Connection(frames, "10.0.0.9", 50100, "10.0.0.20", 80)
    http.handshake(START_US + 100_000)
    http.send(START_US + 101_000, "client", b"GET /cgi-bin/snapshot.cgi HTTP/1.1\r\nHost: 10.0.0.20\r\n\r\n")
    http.send(START_US + 102_000, "server", b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")


def play(tcp: Connection, at_us: int, url: str, sdp: str, setups):
    """DESCRIBE `url`, answered with `sdp`, SETUP of each (track URL, transport), then PLAY, 1 ms apart."""
    tcp.handshake(at_us)
    tcp.send(at_us + 1_000, "client", request(f"DESCRIBE {url}", 1, "Accept: application/sdp\r\n"))
    tcp.send(at_us + 2_000, "server", response(1, "200 OK", f"Content-Type: application/sdp\r\nContent-Base: {url}/\r\n",
                                               sdp))
    at_us += 3_000
    for cseq, (track, transport) in enumerate(setups, start=2):
        tcp.send(at_us, "client", request(f"SETUP {track}", cseq, f"Transport: {transport}\r\n"))
        tcp.send(at_us + 1_000, "server", response(cseq, "200 OK", f"Session: 51;timeout=60\r\nTransport: {transport}\r\n"))
        at_us += 2_000
    tcp.send(at_us, "client", request(f"PLAY {url}/", 9, "Session: 51\r\n"))
    tcp.send(at_us + 1_000, "server", response(9, "200 OK", "Session: 51\r\n"))


INTERLEAVED = "RTP/AVP/TCP;unicast;interleaved=0-1"


def measure_lossy(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 51000, "10.0.0.40", 554)
    play(tcp, START_US - 100_000, "rtsp://10.0.0.40/live", SDP_ONE.format(host="10.0.0.40"),
         [("rtsp://10.0.0.40/live/trackID=0", INTERLEAVED)])
    for sequence in range(1200):
        if sequence % 20 != 10:
            packet = rtp(0x40, sequence, 1000, step=450, marker=sequence % 8 == 7)
            tcp.send(START_US + sequence * 5_000, "server", interleaved(0, packet))


def measure_udp(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 51002, "10.0.0.41", 8554)
    play(tcp, START_US - 90_000, "rtsp://10.0.0.41:8554/main", SDP_AV.format(host="10.0.0.41"), [
        ("rtsp://10.0.0.41:8554/main/track2", "RTP/AVP;unicast;client_port=5002-5003;server_port=6972-6973"),
        ("rtsp://10.0.0.41:8554/main/track1", "RTP/AVP;unicast;client_port=5000-5001;server_port=6970-6971"),
    ])
    for sequence in range(600):
        frames.udp(START_US + sequence * 10_000, "10.0.0.41", 6970, "10.0.0.9", 5000,
                   rtp(0x41, sequence, 500, step=900, marker=sequence % 4 == 3))
    for sequence in range(300):
        frames.udp(START_US + 5_000 + sequence * 20_000, "10.0.0.41", 6972, "10.0.0.9", 5002,
                   rtp(0x4A, sequence, 160, pt=0, step=160))


def measure_group(frames: Frames):
    record = struct.pack("!BBH4s", 4, 0, 0, IPv4Address("239.1.1.2").packed)
    frames.igmp(START_US - 80_000, "10.0.0.9", struct.pack("!BBHHH", 0x22, 0, 0, 0, 1) + record)
    for sequence in range(1201):
        frames.udp(START_US + sequence * 5_000, "10.0.0.42", 40000, "239.1.1.2", 5004,
                   rtp(0x42, sequence, 1000, step=450))


def measure_late(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 51004, "10.0.0.43", 554)
    for sequence in range(300):
        at_us = START_US + sequence * 20_000
        tcp.send(at_us, "server", interleaved(0, rtp(0x43, sequence, 200, step=1800, marker=sequence % 2 == 1)))
        if sequence == 125:
            tcp.send(at_us + 10_000, "client", request("GET_PARAMETER rtsp://10.0.0.43/live/", 31, "Session: 2a\r\n"))
            tcp.send(at_us + 12_000, "server", response(31, "200 OK", "Session: 2a\r\n"))


def measure_stops(frames: Frames):
    tcp = Connection(frames, "10.0.0.9", 51006, "10.0.0.44", 554)
    play(tcp, START_US - 70_000, "rtsp://10.0.0.44/live", SDP_ONE.format(host="10.0.0.44"),
         [("rtsp://10.0.0.44/live/trackID=0", INTERLEAVED)])
    for sequence in range(300):
        tcp.send(START_US + sequence * 10_000, "server",
                 interleaved(0, rtp(0x44, sequence, 500, step=900, marker=sequence % 4 == 3)))


def measure_tls(frames: Frames):
    rng = random.Random(45)
    tcp = Connection(frames, "10.0.0.9", 51008, "10.0.0.45", 322)
    tcp.handshake(START_US - 60_000)
    hello = bytes(rng.randrange(256) for _ in range(200))
    tcp.send(START_US - 59_000, "client", struct.pack("!BHH", 0x16, 0x0301, len(hello)) + hello)
    tcp.send(START_US - 58_000, "server", struct.pack("!BHH", 0x16, 0x0303, len(hello)) + hello)
    for index in range(300):
        record = bytes(rng.randrange(256) for _ in range(256))
        tcp.send(START_US + index * 20_000, "server", struct.pack("!BHH", 0x17, 0x0303, len(record)) + record)


def measure_paths(frames: Frames):
    main_tcp = Connection(frames, "10.0.0.9", 51010, "10.0.0.46", 554)
    sub_tcp = Connection(frames, "10.0.0.9", 51012, "10.0.0.46", 554)
    for tcp, path, at_us in ((main_tcp, "main", START_US - 50_000), (sub_tcp, "sub", START_US - 40_000)):
        url = f"rtsp://10.0.0.46/{path}"
        play(tcp, at_us, url, SDP_ONE.format(host="10.0.0.46"), [(f"{url}/trackID=0", INTERLEAVED)])
    for sequence in range(600):
        main_tcp.send(START_US + sequence * 10_000, "server",
                      interleaved(0, rtp(0x461, sequence, 1000, step=900, marker=sequence % 4 == 3)))
    for sequence in range(300):
        sub_tcp.send(START_US + 2_000 + sequence * 20_000, "server",
                     interleaved(0, rtp(0x462, sequence, 300, step=1800, marker=sequence % 2 == 1)))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("output", help="pcap file to write")
    which = parser.add_mutually_exclusive_group()
    which.add_argument("--noise-only", action="store_true", help="write only traffic that holds no stream")
    which.add_argument("--measure", action="store_true", help="write streams to measure with --capture-file")
    args = parser.parse_args()

    frames = Frames()
    scenarios = [noise] if args.noise_only else [rtsp_tcp, rtsp_udp, rtsp_ipv6, multicast, unicast, silent, noise]
    if args.measure:
        scenarios = [measure_lossy, measure_udp, measure_group, measure_late, measure_stops, measure_tls,
                     measure_paths, unicast, noise]
    for scenario in scenarios:
        scenario(frames)
    with open(args.output, "wb") as out:
        frames.write(out)
    print(f"wrote {len(frames.frames)} frames to {args.output}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
