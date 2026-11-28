#!/usr/bin/env python3
"""Send a synthetic RTP stream over UDP, to drive maek's rtp:// collector.

Verification fixture only. Each packet is an RTP v2 header plus filler
payload. Packets are paced on a fixed schedule with 90 kHz timestamps that
match it, so jitter stays near zero. --drop-every N skips every Nth sequence
number, which maek should report as about 100/N % loss.

Expected numbers: bitrate_kbps ~= rate * (1 - 1/N) * (12 + payload) * 8 / 1000.
"""

import argparse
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
    args = parser.parse_args()
    if args.drop_every == 1:
        parser.error("--drop-every 1 would drop everything; use N >= 2")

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
            due = start + index / args.rate
            if args.duration and due - start >= args.duration:
                break
            delay = due - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            number = index
            index += 1
            if args.drop_every and number % args.drop_every == args.drop_every - 1:
                continue
            timestamp = int(number * 90_000 / args.rate) & 0xFFFFFFFF
            header = struct.pack("!BBHII", 0x80, args.pt & 0x7F, number & 0xFFFF, timestamp, args.ssrc)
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
