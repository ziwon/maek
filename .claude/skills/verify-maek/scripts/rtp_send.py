#!/usr/bin/env python3
"""Send a synthetic RTP stream over UDP, to drive maek's rtp:// collector.

Verification fixture only. Each packet is an RTP v2 header plus filler
payload. Packets are paced on a fixed schedule with 90 kHz timestamps that
match it, so jitter stays near zero. --drop-every N skips every Nth sequence
number, which maek should report as about 100/N % loss.

Expected numbers: bitrate_kbps ~= rate * (1 - 1/N) * (12 + payload) * 8 / 1000.

--fps F sends the same packets per second the way a camera does: every
packet of a frame back-to-back at the frame's time, with one RTP timestamp.
--iframe-every G and --iframe-packets K make the first frame of every G a
burst of K packets, and spread the rest of that group's packets over its
other frames. The average rate and bitrate stay the same.
"""

import argparse
import bisect
import socket
import struct
import sys
import time


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", default="127.0.0.1", help="destination address (unicast or multicast group)")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--rate", type=float, default=200.0, help="packets per second (default 200)")
    parser.add_argument("--payload", type=int, default=1000, help="payload bytes per packet (default 1000)")
    parser.add_argument("--drop-every", type=int, default=0, help="skip every Nth sequence number, N >= 2")
    parser.add_argument("--pt", type=int, default=96, help="RTP payload type (default 96)")
    parser.add_argument("--ssrc", type=lambda v: int(v, 0), default=0x6D61656B)
    parser.add_argument("--duration", type=float, default=0.0, help="stop after this many seconds; 0 runs until killed")
    parser.add_argument("--ttl", type=int, default=1, help="multicast TTL")
    parser.add_argument("--fps", type=float, default=0.0, help="send in frame bursts at this frame rate; 0 paces evenly")
    parser.add_argument("--iframe-every", type=int, default=1, help="with --fps: frames per group (default 1)")
    parser.add_argument("--iframe-packets", type=int, default=0,
                        help="with --fps: packets in the first frame of each group; 0 gives every frame the same")
    args = parser.parse_args()
    if args.drop_every == 1:
        parser.error("--drop-every 1 would drop everything; use N >= 2")

    # Where each packet of one group of frames falls: starts[j] is the index
    # of frame j's first packet.
    starts, group_packets = [0], 0
    if args.fps:
        group_packets = round(args.rate * args.iframe_every / args.fps)
        first = args.iframe_packets or group_packets // args.iframe_every
        others = args.iframe_every - 1
        if first > group_packets or (others == 0 and first != group_packets):
            parser.error("--iframe-packets does not fit the group: rate * iframe-every / fps packets")
        sizes = [first] + [(group_packets - first) // others + (j < (group_packets - first) % others)
                           for j in range(others)]
        starts = [sum(sizes[:j]) for j in range(len(sizes))]

    def schedule(number: int) -> tuple[float, int]:
        """When packet `number` is due, in seconds from the start, and its RTP timestamp."""
        if not args.fps:
            return number / args.rate, int(number * 90_000 / args.rate)
        group, offset = divmod(number, group_packets)
        frame = group * args.iframe_every + bisect.bisect_right(starts, offset) - 1
        return frame / args.fps, int(frame * 90_000 / args.fps)

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, args.ttl)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
    destination = (args.host, args.port)
    filler = b"\xab" * args.payload

    print(f"READY rtp_send -> {args.host}:{args.port} rate={args.rate} payload={args.payload} "
          f"drop_every={args.drop_every}", flush=True)
    start = time.monotonic()
    index = 0
    sent = 0
    try:
        while True:
            offset, timestamp = schedule(index)
            if args.duration and offset >= args.duration:
                break
            delay = start + offset - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            number = index
            index += 1
            if args.drop_every and number % args.drop_every == args.drop_every - 1:
                continue
            header = struct.pack("!BBHII", 0x80, args.pt & 0x7F, number & 0xFFFF, timestamp & 0xFFFFFFFF, args.ssrc)
            try:
                sock.sendto(header + filler, destination)
                sent += 1
            except OSError as error:
                # Nobody listening on a unicast port yields ECONNREFUSED; keep going.
                print(f"send error: {error}", file=sys.stderr, flush=True)
    except KeyboardInterrupt:
        pass
    print(f"DONE sent={sent} skipped={index - sent}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
